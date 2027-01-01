//! Renders Kuvo's screens offscreen against the stand-in box, in light and dark, to
//! `gpui/shots/screens-<screen>-{light,dark}.png`. No window opens, nothing real is reached.
//!
//! `../scripts/cargo-locked.sh run -p kuvo --features shots --bin shots [-- <screen>...]`

use std::{path::PathBuf, sync::Arc};

use gpui::{AppContext as _, Context, Focusable as _, HeadlessAppContext, Window, point, px, size};
use kuvo::activity_sections::Section;
use kuvo::area::Area;
use kuvo::panel::Kind;
use kuvo_box::git::Group;
use kuvo::this_kuvo::Stands;
use kuvo::stand_in::areas::UsageSample;
use kuvo::stand_in::moves::Scenario as MoveScenario;
use kuvo::stand_in::settings::Storage;
use kuvo_box::moves::{Kind as MoveKind, Target as MoveTarget};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::bots::{Act as BotAct, BotsView};
use kuvo::queue::{Act as QueueAct, Field, Filter, QueueView, Target};
use kuvo::settings::{SettingsView, sign_in::SignIn};
use kuvo::{Workspace, bind_keys};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Assets, Theme};

/// Drafts of the pieces shared across the app (`pieces-*`).
#[path = "shots/pieces.rs"]
mod pieces;

/// Drafts of a ring's usage card at one height (`usage-card-*`).
#[path = "shots/usage_card.rs"]
mod usage_card;

/// The caps Kuvo holds turns at: Settings › Usage, a bot's own on its Activity card, and its
/// conversation waiting at one (`caps-*`).
#[path = "shots/plan_caps.rs"]
mod plan_caps;

/// The ring under the message box, by how near the conversation is to its limit (`context-ring`).
#[path = "shots/context_ring.rs"]
mod context_ring;

/// The bots and group chats pinned on top of the list, in every state (`pins-*`).
#[path = "shots/group_faces.rs"]
mod group_faces;
#[path = "shots/pins.rs"]
mod pins;

/// The one column at the window's left, in every state (`column-*`).
#[path = "shots/column.rs"]
mod column;
#[path = "shots/whats_new.rs"]
mod whats_new;

/// The line under a conversation while its agent works, in every state (`line-*`).
#[path = "shots/bot_chat.rs"]
mod bot_chat;
#[path = "shots/live_line.rs"]
mod live_line;
/// A project's session taken to another computer and home again, at each step (`trip-*`).
#[path = "shots/trips.rs"]
mod trips;
#[path = "shots/group_rows.rs"]
mod group_rows;

/// The picture on the GitHub page (`readme`).
#[path = "shots/readme.rs"]
mod readme;

/// A turn's steps between its words, in every state (`steps-*`).
#[path = "shots/turn_steps.rs"]
mod turn_steps;

/// The Vault over two real boxes, asked for by name (`joined-vault-token`).
#[path = "shots/joined.rs"]
mod joined;
/// The bar at the message box over two real boxes, asked for by name (`joined-sign-in`).
#[path = "shots/joined_sign_in.rs"]
mod joined_sign_in;

#[path = "shots/accounts.rs"]
mod every_account;
#[path = "shots/first_minutes.rs"]
mod first_minutes;
#[path = "shots/sign_in_waits.rs"]
mod sign_in_waits;
#[path = "shots/heard.rs"]
mod heard;
#[path = "shots/sandbox_ends.rs"]
mod sandbox_ends;
#[path = "shots/everywhere.rs"]
mod everywhere;
#[path = "shots/updates.rs"]
mod every_updates;
#[path = "shots/project_starts.rs"]
mod project_starts;
#[path = "shots/reasons.rs"]
mod reasons;
#[path = "shots/permissions.rs"]
mod every_permission;
#[path = "shots/own.rs"]
mod every_own;
#[path = "shots/search.rs"]
mod every_search;
#[path = "shots/start_in.rs"]
mod every_start;

/// The moment the stand-in's sessions are seen at, so the times read the same in every shot.
const NOW: f64 = 1_794_650_000_000.0;

struct Screen {
    slug: &'static str,
    width: f32,
    height: f32,
    /// The session open (none: the landing view).
    session: Option<&'static str>,
    /// What's typed in the composer.
    typed: Option<&'static str>,
    empty: bool,
    /// Tool steps opened (a step's id, and which of its blocks), and outputs shown whole.
    opens: &'static [(&'static str, usize)],
    /// How many rows the keyboard walks down.
    walks: usize,
    /// Files attached in the composer (from `gpui/`).
    attach: &'static [&'static str],
    /// What the side panel shows (none: it's closed).
    panel: Option<Panel>,
}

type Panel = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// The Marketplace of a box that keeps each computer's sign-in (#5457): five computers, one a Kuvo
/// from before and one away, and where Cloudflare and the others stand in each step.
fn market_fleet(stand_in: &StandIn, step: &str) {
    use kuvo::stand_in::marketplace::Layout;
    stand_in.marketplace_fleet(if matches!(step, "9-one" | "10-token") { Layout::One } else { Layout::Five });
    if step != "1-add" {
        stand_in.marketplace_cloudflare();
    }
    let done = |app: &str, on: &[&str]| on.iter().for_each(|computer| stand_in.marketplace_sign_in_done(app, computer));
    match step {
        "3-signing" => done("cloudflare", &["here-key"]),
        "4-app" => done("linear", &["here-key"]),
        "5-sheet" | "6-remove" | "11-rename" => {
            done("cloudflare", &["here-key", "hetzner-key"]);
            stand_in.marketplace_sign_in_refused("cloudflare", "lokum-key");
        }
        "7-list" | "8-back" => {
            done("cloudflare", &["here-key", "hetzner-key"]);
            done("notion", &["hetzner-key", "lokum-key"]);
            done("sentry", &["hetzner-key"]);
            if step == "8-back" {
                stand_in.marketplace_computer_away("air-key", false);
            }
        }
        _ => {}
    }
}

/// Integrations signed in per computer, each row saying what's missing (#5571): four computers
/// (This Mac, mini-local, lokum-tailscale, hetzner), one integration or 20+, the Not Signed In
/// filter, the sheet picking computers, the walk mid-way and finished, a refusal, one computer
/// alone, eight computers, a token integration (one computer away, checking, refused, saving,
/// saved) and a box from before.
fn market_5571(stand_in: &StandIn, step: &str) {
    use kuvo::stand_in::marketplace::{Layout, Script};
    let layout = match step {
        "alone" => Layout::One,
        "eight" => Layout::Eight,
        _ => Layout::Four,
    };
    stand_in.marketplace_fleet(layout);
    stand_in.marketplace_many_integrations(matches!(step, "many" | "token" | "token-away" | "token-checking" | "token-refused" | "token-saving" | "token-done" | "alone" | "eight"));
    let done = |app: &str, on: &[&str]| on.iter().for_each(|computer| stand_in.marketplace_sign_in_done(app, computer));
    match step {
        "sheet" | "token-away" => stand_in.marketplace_computer_away("hetzner-key", true),
        "one" => stand_in.marketplace_computer_away("lokum-key", true),
        "token-done" => stand_in.marketplace_token_fails("hetzner-key", "hetzner couldn’t reach GitHub to check the token."),
        "token-refused" => stand_in.marketplace_token_check(Some((422, "GitHub refused this token."))),
        "walk" => stand_in.marketplace_walk_script(Script::FirstDone),
        "finished" => stand_in.marketplace_walk_script(Script::AllDone),
        "finished-refused" => stand_in.marketplace_walk_script(Script::Refuse("hetzner-key".into())),
        "refused" => {
            done("mcp-cloudflare-com", &["mini-key", "lokum-key"]);
            stand_in.marketplace_sign_in_refused("mcp-cloudflare-com", "hetzner-key");
        }
        "alone" => done("linear", &["here-key"]),
        "eight" => done("mcp-cloudflare-com", &["mini-local-key"]),
        _ => {}
    }
}

/// An integration turned off and on for one computer: the only one there is (`one-`), or one of
/// four (This Mac, mini-local, lokum-tailscale, hetzner).
fn market_turn(stand_in: &StandIn, state: &str) {
    use kuvo::stand_in::marketplace::Layout;
    let one = state.starts_with("one-");
    stand_in.marketplace_fleet(if one { Layout::One } else { Layout::Four });
    for app in ["notion", "sentry", "internal-deploy", "linear", "github"] {
        for computer in if one { &["here-key"][..] } else { &["here-key", "mini-key", "lokum-key", "hetzner-key"] } {
            stand_in.marketplace_sign_in_done(app, computer);
        }
    }
    let off = |app: &str, on: &[&str]| on.iter().for_each(|computer| stand_in.marketplace_turn(app, computer, false));
    match state {
        "one-off" | "one-off-menu" | "one-turning-on" | "one-list" => off("notion", &["here-key"]),
        "one-off-ended" => {
            stand_in.marketplace_sign_in_refused("notion", "here-key");
            off("notion", &["here-key"]);
        }
        "off" => off("notion", &["hetzner-key"]),
        "two-off" | "two-off-menu" => off("notion", &["here-key", "hetzner-key"]),
        "all-off" => off("notion", &["here-key", "mini-key", "lokum-key", "hetzner-key"]),
        "needs" => {
            off("notion", &["hetzner-key"]);
            stand_in.marketplace_sign_in_refused("notion", "hetzner-key");
            stand_in.marketplace_sign_in_refused("notion", "mini-key");
        }
        "away" => {
            off("notion", &["hetzner-key"]);
            stand_in.marketplace_computer_away("mini-key", true);
        }
        "older" => stand_in.marketplace_cant_switch("hetzner-key"),
        "failed" | "one-failed" => stand_in.marketplace_turn_fails(true),
        "public" => off("cloudflare-docs", &["hetzner-key"]),
        "command-off" => stand_in.marketplace_turn_command("mini-key", "postgres", false),
        "list" => {
            off("notion", &["hetzner-key"]);
            off("sentry", &["here-key", "hetzner-key"]);
            off("linear", &["here-key", "mini-key", "lokum-key", "hetzner-key"]);
            off("github", &["hetzner-key"]);
            stand_in.marketplace_sign_in_refused("github", "mini-key");
            stand_in.marketplace_turn_command("mini-key", "postgres", false);
        }
        _ => {}
    }
}

/// Create Project's sheet with two folders added on this computer.
fn ui1127_create_project(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.add_project(window, cx);
    if let Some(sheet) = workspace.create_project().cloned() {
        sheet.update(cx, |sheet, cx| {
            sheet.add_folder("/Users/sam/Projects/website".into(), cx);
            sheet.add_folder("/Users/sam/Projects/api".into(), cx);
        });
    }
}

/// Create Project's sheet as it opens.
fn ui1127_create_project_empty(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.add_project(window, cx);
}

/// A computer's settings left at Storage, then Sessions, then the Settings button: back at Storage.
fn ui1127_settings_back(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_setting("box//storage", window, cx);
    workspace.show_area(kuvo::area::Area::Sessions, window, cx);
    workspace.open_settings(window, cx);
}

/// Mira, a bot on devbox, with its conversation open (as reopening comes back to it).
fn ui1127_bot_elsewhere(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(kuvo::area::Area::Bots, window, cx);
    let session = workspace.area_view(kuvo::area::Area::Bots).and_then(|view| match view.read(cx).bots() {
        kuvo::areas::Reading::Ready(bots) => bots.elsewhere.iter().find(|bot| bot.id == "bot_mira").map(|bot| bot.session.clone()),
        _ => None,
    });
    if let Some(session) = session {
        workspace.open_bot_chat("bot_mira", &session, None, window, cx);
    }
}

/// Codex's card with "Use a Reset" asked, in its own line.
fn ui1127_use_reset(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().clone().update(cx, |rings, cx| {
        rings.read_at_once(cx);
        rings.show_card(1, cx);
        rings.ask_reset("codex#pro".into(), cx);
    });
}

/// Two quotes over the composer as chips: the first with a reply, the second without.
fn quotes_answered(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = workspace.conversation().expect("the conversation").clone();
    let composer = view.read(cx).composer().clone();
    composer.update(cx, |composer, cx| composer.add_quote(kuvo_box::quoting::Quote { text: "Moving reset() into the success path keeps what was typed.".into(), response: "Yes, do that, and keep the focus on the email field.".into() }, cx));
    view.update(cx, |view, cx| view.quote("The 409 now sets the error on the email field.", window, cx));
}

/// What the "sent-files-*" screens carry, by name: a picture (`png`), a PDF, and files of other kinds.
fn sent_files_named(kind: &str) -> Vec<&'static str> {
    match kind {
        "one-picture" => vec!["Pasted Image 2026-12-05 at 01.22.28.png"],
        "one-pdf" => vec!["kasım.pdf"],
        "both" => vec!["kasım.pdf", "Pasted Image 2026-12-05 at 01.22.28.png"],
        // (The PDF is gone from its computer by the time it's shown, #5557.)
        "gone" => vec!["kasım.pdf", "crash.log"],
        _ => vec!["Pasted Image 2026-12-05 at 01.22.28.png", "kasım.pdf", "crash.log", "notes.md", "budget.csv", "main.rs", "bundle.zip", "Pasted Image 2026-12-05 at 01.26.03.png"],
    }
}

fn sent_files_bytes(name: &str) -> Vec<u8> {
    match name.rsplit('.').next().unwrap_or("") {
        "png" => encode_png(checkout_desktop_image(name.contains("01.26"))),
        "pdf" => b"%PDF-1.4\n/Type /Page\n/Type /Page\n/Type /Page\n".to_vec(),
        "log" => b"15:02:11 INFO started\n15:02:12 WARN retrying\n15:02:14 ERROR gave up\n".to_vec(),
        "md" => b"# Notes\n\nThe checkout needs a dark surface.\n- card\n- total\n".to_vec(),
        "csv" => b"Item,Count,Price\nApples,3,1.20\nPears,7,2.10\n".to_vec(),
        "rs" => b"use std::fmt;\n\nfn main() {\n    let total = 3;\n    println!(\"{total}\");\n}\n".to_vec(),
        _ => vec![0; 48 * 1024],
    }
}

/// A folder of the screens' own, under the temporary one.
fn sent_files_dir() -> PathBuf {
    std::env::temp_dir().join("kuvo-5555-shots")
}

/// One of yours, sent with the files of a "sent-files-*" screen as a box keeps them: the picture
/// carried in the message, the rest kept in a folder of the box's own (named only by its file).
fn sent_files_message(stand_in: &StandIn, kind: &str) {
    use base64::Engine as _;
    let dir = sent_files_dir();
    let kept = dir.join("dd13b45d");
    std::fs::create_dir_all(&kept).ok();
    let (mut carried, mut paths) = (Vec::new(), Vec::new());
    let names = sent_files_named(kind);
    for name in &names {
        let bytes = sent_files_bytes(name);
        if kind == "gone" && name.ends_with(".pdf") {
            let _ = std::fs::remove_file(kept.join(name));
            paths.push(kept.join(name).to_string_lossy().into_owned());
        } else if name.ends_with(".png") {
            carried.push(serde_json::json!({ "mime": "image/png", "name": name, "source": { "type": "uri", "uri": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)) } }));
        } else {
            std::fs::write(kept.join(name), &bytes).ok();
            paths.push(kept.join(name).to_string_lossy().into_owned());
        }
    }
    let words = format!("{} what do you make of these?", names.iter().map(|name| format!("[{name}]")).collect::<Vec<_>>().join(" "));
    stand_in.add_message("ses_recipes", serde_json::json!({
        "type": "user", "id": "msg_files", "time": { "created": NOW - 60_000. }, "text": words, "files": carried,
        "metadata": { "kuvo": { "parts": { "words": words, "paths": paths } } },
    }));
}

/// The same files, attached in the composer, for the screen to show beside what was sent.
fn sent_files_composer(kind: &str, workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(view) = workspace.conversation().cloned() else { return };
    let composer = view.read(cx).composer().clone();
    let dir = sent_files_dir();
    let paths: Vec<PathBuf> = sent_files_named(kind)
        .into_iter()
        .map(|name| {
            std::fs::write(dir.join(name), sent_files_bytes(name)).ok();
            dir.join(name)
        })
        .collect();
    composer.update(cx, |composer, cx| composer.attach(paths, cx));
}

fn sent_files_one_picture(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    sent_files_composer("one-picture", workspace, cx);
}

fn sent_files_one_pdf(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    sent_files_composer("one-pdf", workspace, cx);
}

fn sent_files_both(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    sent_files_composer("both", workspace, cx);
}

fn sent_files_many(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    sent_files_composer("many", workspace, cx);
}

/// Nine pictures alike in name ("sent-files-named*", #5956), each written before what was said
/// of it.
fn named_pictures() -> Vec<(String, &'static str)> {
    let said = [
        "this warning message does not help, whatever it is for.",
        "these warnings are way too long; plain fields would say it's not changeable from here.",
        "B is the right direction but still too wordy.",
        "a back and forth button with the current question would be better",
        "this one should be in chat, but the form feels off",
        "I don't like this empty state at all",
        "does this loading state look right to you?",
        "B is better here, but again too crowded.",
        "this is good.",
    ];
    said.into_iter().enumerate().map(|(n, said)| (format!("Pasted Image 2026-12-12 at 10.25.{}.png", 30 + n), said)).collect()
}

/// One of yours with the nine pictures, each named before what was said of it, as the box of a bot
/// on another computer keeps it: the pictures carried in the message, and where each one's
/// `[name]` stands (`attachments`).
fn sent_named_message(stand_in: &StandIn) {
    use base64::Engine as _;
    let (mut words, mut carried, mut said) = (String::new(), Vec::new(), Vec::new());
    for (n, (name, comment)) in named_pictures().into_iter().enumerate() {
        let bytes = encode_png(checkout_desktop_image(n % 2 == 1));
        let start = words.len();
        words.push_str(&format!("[{name}] {comment}\n"));
        carried.push(serde_json::json!({ "mime": "image/png", "name": name, "source": { "type": "uri", "uri": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)) } }));
        said.push(serde_json::json!({ "name": name, "kind": "picture", "kindLabel": "PNG", "size": bytes.len(), "file": n, "uri": null, "written": { "start": start, "end": start + name.len() + 2 } }));
    }
    let words = words.trim_end().to_owned();
    stand_in.add_message("ses_recipes", serde_json::json!({
        "type": "user", "id": "msg_files", "time": { "created": NOW - 60_000. }, "text": words, "files": carried,
        "metadata": { "kuvo": { "parts": { "words": words } } }, "attachments": said,
    }));
}

/// Two of the same pictures in the composer, each named before what's said of it: the names as
/// they're written, beside the same names sent.
fn sent_named_composer(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = workspace.conversation().cloned() else { return };
    let composer = view.read(cx).composer().clone();
    let field = composer.read(cx).field().clone();
    let dir = sent_files_dir();
    std::fs::create_dir_all(&dir).ok();
    let (mut paths, mut words) = (Vec::new(), Vec::new());
    for (n, (name, comment)) in named_pictures().into_iter().take(2).enumerate() {
        let path = dir.join(&name);
        std::fs::write(&path, encode_png(checkout_desktop_image(n % 2 == 1))).ok();
        paths.push(path);
        words.push(format!("[{name}] {comment}"));
    }
    // (Attached with the words that name them, as a draft comes back.)
    composer.update(cx, |composer, cx| composer.attach(paths, cx));
    field.update(cx, |field, cx| field.set_text(&words.join("\n"), cx));
}

/// Two pictures pasted while writing: their names chips in the words.
fn picture_chips(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = workspace.conversation().cloned() else { return };
    let composer = view.read(cx).composer().clone();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../assets/marks");
    let field = composer.read(cx).field().clone();
    composer.update(cx, |composer, cx| composer.attach_named([root.join("kuvo-light.png")], cx));
    field.update(cx, |field, cx| field.write("the sign-up form after the fix, and before:", cx));
    composer.update(cx, |composer, cx| composer.attach_named([root.join("kuvo-dark.png")], cx));
}

/// Part of a reply selected and quoted: its reply box under it, answered, with a picture.
fn quote_reply(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = workspace.conversation().cloned() else { return };
    view.update(cx, |view, cx| {
        view.select_text("When the server", "(the email is taken)", window, cx);
        view.quote_selection(window, cx);
    });
    let composer = view.read(cx).composer().clone();
    if let Some(field) = composer.read(cx).reply_field() {
        field.update(cx, |field, cx| field.set_text("Should it say which field?", cx));
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../assets/marks");
    composer.update(cx, |composer, cx| composer.attach_to_reply(vec![root.join("kuvo-light.png")], cx));
}

/// Ask in side chat over a selection: a new side chat, the words quoted over its field.
fn side_chat_quote(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.arrive(kuvo::panel::Arrival::NewSideChat("When the server answers 409 (the email is taken), the error path calls reset() before it shows the message".into()), cx);
}

/// Two quotes answered, sent: in the conversation, each answer under its quote, in the order written.
fn quotes_sent(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = workspace.conversation().expect("the conversation").clone();
    let composer = view.read(cx).composer().clone();
    let answers = [
        ("Moving reset() into the success path keeps what was typed.", "Yes, do that, and keep the focus on the email field."),
        ("The 409 now sets the error on the email field.", "Good. Say which address is taken in the message too."),
    ];
    let _ = window;
    for (quote, answer) in answers {
        composer.update(cx, |composer, cx| composer.add_quote(kuvo_box::quoting::Quote { text: quote.into(), response: answer.into() }, cx));
    }
    composer.update(cx, |composer, cx| composer.send(cx));
}

const MSGFIX_SENT: &str = "Check the error copy against the tone guide too";
const MSGFIX_QUEUED: &str = "Then do the same for the password field: keep it, and say what's wrong with it";

fn msgfix_opened(id: &str, words: &str) -> kuvo_box::queue::Opened {
    kuvo_box::queue::Opened { id: id.into(), draft: words.into(), attached: Vec::new(), revision: 0 }
}

fn msgfix_edit(workspace: &mut Workspace, id: &str, words: &str, queued: bool, cx: &mut Context<Workspace>) -> gpui::Entity<kuvo::composer::Composer> {
    let composer = workspace.conversation().expect("the conversation").read(cx).composer().clone();
    composer.update(cx, |composer, cx| composer.begin_edit(id.into(), msgfix_opened(id, words), queued, cx));
    composer
}

fn msgfix_queued_editing(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    msgfix_edit(workspace, "msg_w1", MSGFIX_QUEUED, true, cx);
}

fn msgfix_sent_editing(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    msgfix_edit(workspace, "msg_w0", MSGFIX_SENT, false, cx);
}

fn msgfix_edit_ask(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let composer = msgfix_edit(workspace, "msg_w1", MSGFIX_QUEUED, true, cx);
    let field = composer.read(cx).field().clone();
    field.update(cx, |field, cx| field.set_text("Then do the same for the password field, and the username", cx));
    msgfix_edit(workspace, "msg_w0", MSGFIX_SENT, false, cx);
}

fn msgfix_already_went(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let composer = msgfix_edit(workspace, "msg_w1", MSGFIX_QUEUED, true, cx);
    let field = composer.read(cx).field().clone();
    field.update(cx, |field, cx| field.set_text("Then do the same for the password field, and the username", cx));
    composer.update(cx, |composer, cx| composer.save_edit(cx));
}

/// The model picker open from the composer's chip (#775): on the model's provider, a search typed,
/// and another provider picked in the rail.
fn model_picker(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::model_picker::ModelPicker>> {
    let composer = workspace.conversation().expect("the conversation").read(cx).composer().clone();
    composer.update(cx, |composer, cx| composer.open_model_picker(window, cx))
}
fn model_picker_open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    model_picker(workspace, window, cx);
}
/// A conversation on another computer that isn't answering, its last copy shown: its picker says
/// so instead of listing models it can't be put on now (#5309).
fn model_picker_away(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = workspace.conversation().expect("the conversation").clone();
    let client = view.read(cx).client().clone();
    let mut conversation = kuvo::conversation::read_now(&client, "ses_signup").expect("the conversation");
    conversation.away = Some(kuvo_box::messages::Away {
        computer: kuvo_box::messages::AwayComputer { id: "key_minilocal".into(), name: "mini-local".into() },
        last_seen: Some(NOW - 12. * 60_000.),
        updating: false,
        back_at: None,
        standby: false,
        missing: false,
    });
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    model_picker(workspace, window, cx);
}
fn model_picker_search(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.type_search("son", cx));
    }
}
fn model_picker_provider(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.show_rail("openai", cx));
    }
}

/// Your accounts with Claude Code (#833): its tab with one account, with two (the switch), with ten
/// (the switch's list open), and a search across them.
/// (From a new conversation's composer, which offers the coding agents' models.)
fn landing_model_picker(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::model_picker::ModelPicker>> {
    let composer = workspace.landing().clone();
    composer.update(cx, |composer, cx| composer.open_model_picker(window, cx))
}
fn model_picker_accounts(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = landing_model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.show_rail("claude", cx));
    }
}
/// Every model, as ★ lists them where there's a star.
fn model_look_all(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = landing_model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.show_rail("starred", cx));
    }
}
fn model_look_antigravity(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = landing_model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.show_rail("antigravity", cx));
    }
}
fn model_look_search(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = landing_model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.type_search("opus", cx));
    }
}
fn model_picker_accounts_open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = landing_model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| {
            picker.show_rail("claude", cx);
            picker.open_accounts(window, cx);
        });
    }
}
/// The one picker (#975), from a new conversation's composer on Codex's GPT-6-Luna at Medium: on
/// Codex, on Claude Code, on ★, a search across providers, a row highlighted
/// with its ☆, and the permissions open.
fn on_luna(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    let composer = workspace.landing().clone();
    composer.update(cx, |composer, cx| composer.pick(kuvo_box::typed::ModelRef { provider_id: "codex-cli".into(), id: "gpt-6-luna".into(), variant: Some("medium".into()) }, cx));
}
fn model_chip_luna(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    on_luna(workspace, cx);
}
fn picker_on(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>, rail: &str) -> Option<gpui::Entity<kuvo::model_picker::ModelPicker>> {
    on_luna(workspace, cx);
    let picker = landing_model_picker(workspace, window, cx)?;
    if !rail.is_empty() {
        picker.update(cx, |picker, cx| picker.show_rail(rail, cx));
    }
    Some(picker)
}
fn model_picker_codex(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    picker_on(workspace, window, cx, "");
}
fn model_picker_claude_code(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    picker_on(workspace, window, cx, "claude");
}
fn model_picker_favourites(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    picker_on(workspace, window, cx, "starred");
}
fn model_picker_search_all(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = picker_on(workspace, window, cx, "") {
        picker.update(cx, |picker, cx| picker.type_search("gpt 6", cx));
    }
}
/// Grok Build found by the name it had before.
fn model_picker_grok_build(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = picker_on(workspace, window, cx, "") {
        picker.update(cx, |picker, cx| picker.type_search("cursor", cx));
    }
}
fn model_picker_row_hover(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = picker_on(workspace, window, cx, "") {
        picker.update(cx, |picker, cx| picker.highlight(2, cx));
    }
}
fn model_picker_permissions(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = picker_on(workspace, window, cx, "") {
        picker.update(cx, |picker, cx| picker.open_permissions(cx));
    }
}
/// The conversation's picker with its permissions open (what the mode menu was).
fn mode_menu(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.open_permissions(cx));
    }
}

fn model_picker_accounts_search(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(picker) = landing_model_picker(workspace, window, cx) {
        picker.update(cx, |picker, cx| picker.type_search("opus 5.5", cx));
    }
}

fn bot_wake_list(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_chat(workspace, window, cx);
    open_activity(workspace, cx);
}

/// Edit on one of your sent messages (#5273): the conversation it's drawn on, your second message's
/// words, and those words edited.
const EDIT_ASKED: &str = "Make the toggle remember the choice, and add a Light / Dark / System picker.";
const EDIT_EDITED: &str = "Make the toggle remember the choice, and add a Light / Dark / System picker at the top of Appearance.";

/// "Dark mode for the settings page" with three messages of yours, each its box offers to edit; or,
/// `after`, as it goes on once the second was edited and sent: it and what came after it replaced
/// by the edited words and the agent's new turn, with nothing saying so.
fn edit_sent_conversation(stand_in: &StandIn, after: bool) {
    use serde_json::json;
    let t = NOW - 50.0 * 60_000.;
    let user = |id: &str, at: f64, words: &str| json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "canEdit": true, "metadata": { "kuvo": { "parts": { "words": words } } } });
    let patch = |file: &str, added: usize, removed: usize| json!({ "file": file, "additions": added, "deletions": removed, "status": (if removed == 0 && added > 20 { "added" } else { "modified" }), "patch": format!("--- a/{file}\n+++ b/{file}\n@@ -1,3 +1,4 @@\n import {{ tokens }} from './tokens';\n+export const theme = tokens.dark;\n") });
    let edit = |id: &str, file: &str, added: usize, removed: usize| json!({ "type": "tool", "id": id, "name": "edit", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/Projects/website/{file}") }, "metadata": { "files": [patch(file, added, removed)] } } });
    let read = |id: &str, file: &str| json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/Projects/website/{file}") } } });
    let reply = |id: &str, at: f64, mut content: Vec<serde_json::Value>, words: &str| {
        content.push(json!({ "type": "text", "text": words }));
        json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 30_000. }, "agent": "build", "finish": "stop", "content": content })
    };
    let idle = |id: &str, at: f64| json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
    stand_in.add_message("ses_dark", user("msg_d1", t, "Add a dark mode to the settings page that follows the system setting."));
    stand_in.add_message("ses_dark", reply("msg_d2", t + 1000., vec![read("d_r1", "src/settings/Settings.tsx"), edit("d_e1", "src/theme/tokens.ts", 48, 2)], "Added dark tokens and switched the settings page to follow `prefers-color-scheme`."));
    stand_in.add_message("ses_dark", idle("msg_d2i", t + 31_000.));
    if after {
        stand_in.add_message("ses_dark", user("msg_d7", NOW - 3. * 60_000., EDIT_EDITED));
        stand_in.add_message("ses_dark", reply("msg_d8", NOW - 3. * 60_000. + 1000., vec![read("d_r9", "src/settings/Theme.tsx"), edit("d_e9", "src/settings/Theme.tsx", 40, 6), edit("d_e10", "src/settings/ThemePicker.tsx", 61, 0)], "The choice is kept in local storage and read before the first paint. The picker is now the first row of Appearance."));
        stand_in.add_message("ses_dark", idle("msg_d8i", NOW - 3. * 60_000. + 31_000.));
        return;
    }
    stand_in.add_message("ses_dark", user("msg_d3", t + 10. * 60_000., EDIT_ASKED));
    stand_in.add_message("ses_dark", reply("msg_d4", t + 10. * 60_000. + 1000., vec![read("d_r2", "src/settings/Theme.tsx"), edit("d_e2", "src/settings/Theme.tsx", 42, 6), edit("d_e3", "src/settings/ThemePicker.tsx", 58, 0), edit("d_e4", "src/lib/storage.ts", 12, 1), edit("d_e6", "src/settings/theme.test.ts", 31, 0)], "The choice is kept in local storage and read before the first paint, so there's no flash. The picker sits at the top of Appearance; the tests cover all three choices."));
    stand_in.add_message("ses_dark", idle("msg_d4i", t + 10. * 60_000. + 31_000.));
    stand_in.add_message("ses_dark", user("msg_d5", t + 20. * 60_000., "The picker's labels are cut off on narrow screens."));
    stand_in.add_message("ses_dark", reply("msg_d6", t + 20. * 60_000. + 1000., vec![edit("d_e5", "src/settings/ThemePicker.tsx", 3, 2)], "The labels wrap now under 360 points instead of being cut off."));
    stand_in.add_message("ses_dark", idle("msg_d6i", t + 20. * 60_000. + 31_000.));
}

/// A group chat's title beside its members (`column::titled`).
const fn title_screen(slug: &'static str, width: f32) -> Screen {
    Screen { slug, width, height: 480., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::group) }
}

const fn chrome_screen(slug: &'static str, width: f32) -> Screen {
    Screen { slug, width, height: 600., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None }
}

// Supply only the desktop's inputs. The workspace lays out and draws the actual controls.
fn chrome_frame(slug: &str) -> Option<kuvo::chrome::Frame> {
    use gpui::{WindowButton::*, WindowButtonLayout};
    use kuvo::chrome::Frame;
    Some(match slug {
        "chrome-restored" | "chrome-narrow" | "chrome-menu" | "column-title-windows-wide" | "column-title-windows-narrow" | "column-title-windows-smallest" => Frame::Windows { maximized: false },
        "chrome-maximized" => Frame::Windows { maximized: true },
        "chrome-gnome" => Frame::Linux {
            layout: WindowButtonLayout { left: [None; 3], right: [Some(Close), None, None] },
            maximized: false,
        },
        "chrome-kde" => Frame::Linux {
            layout: WindowButtonLayout { left: [Some(Close), Some(Minimize), Some(Maximize)], right: [None; 3] },
            maximized: false,
        },
        _ => return None,
    })
}

const SCREENS: &[Screen] = &[
    chrome_screen("chrome-restored", 1200.),
    chrome_screen("chrome-maximized", 1200.),
    chrome_screen("chrome-menu", 1200.),
    chrome_screen("chrome-narrow", 720.),
    chrome_screen("chrome-gnome", 1200.),
    chrome_screen("chrome-kde", 1200.),
    // Edit on one of your sent messages (#5273): the pointer on Edit under yours, the message in
    // its editing card, and the conversation going on once it was sent.
    Screen { slug: "edit-sent-hover", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "edit-sent-editing", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "edit-sent-after", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // One of yours with only a picture, the pointer on it: its time and Edit (#5342).
    Screen { slug: "edit-sent-files", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // An agent's answer before its last tool calls and its closing line, both replies, with its
    // finished thinking and steps done (#5250, #5166).
    Screen { slug: "thinking-replies", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[("b", 1)], walks: 0, attach: &[], panel: None },
    Screen { slug: "chat-folder-changes", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    Screen { slug: "chat-plain-panel", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    // #5481: a session's pull request in the sidebar, in each of the nine states, and the row's card.
    Screen { slug: "pull-icons", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "pull-card-running", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_card_running) },
    Screen { slug: "pull-card-plain", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_card_plain) },
    Screen { slug: "pull-card-failing", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_card_failing) },
    Screen { slug: "pull-card-conflicts", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_card_conflicts) },
    Screen { slug: "pull-card-approved", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_card_approved) },
    Screen { slug: "pull-card-merged", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_card_merged) },
    Screen { slug: "help-menu", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bot-wake-row-waking", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "bot-wake-row-scheduled", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "bot-wake-badge-hover", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "bot-wake-row-none", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "bot-wake-chip", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat) },
    Screen { slug: "bot-wake-list-many", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_wake_list) },
    Screen { slug: "bot-wake-list-long-note", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_wake_list) },
    Screen { slug: "bot-wake-list-empty", width: 1200., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_wake_list) },
    // The model picker (#775): open on the conversation's provider, searching, another provider;
    // and the composer's row with a message written (the paperclip, the picks and Send on one line).
    // One mode mark on the model, and the shared picker at both text sizes.
    Screen { slug: "mode-once-new", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "mode-once-conversation", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "mode-once-card", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(mode_menu) },
    Screen { slug: "mode-once-holding", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "mode-once-side", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_side_chat) },
    Screen { slug: "mode-once-bot", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_empty) },
    Screen { slug: "mode-once-subagent", width: 1280., height: 820., session: Some("ses_sub"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "mode-once-narrow", width: 760., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "mode-once-group", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat) },
    Screen { slug: "model-picker-larger", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_open) },
    Screen { slug: "model-picker-side", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(side_model_picker) },
    Screen { slug: "model-picker-side-larger", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(side_model_picker) },
    Screen { slug: "model-picker", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_open) },
    Screen { slug: "model-picker-away", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_away) },
    Screen { slug: "model-picker-search", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_search) },
    Screen { slug: "model-picker-accounts-one", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-picker-accounts-two", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-picker-accounts-ten-open", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts_open) },
    Screen { slug: "model-picker-accounts-search", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts_search) },
    // The one picker, laid out in four parts (#975).
    Screen { slug: "model-chip", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_chip_luna) },
    Screen { slug: "model-picker-codex", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_codex) },
    // The line under the list: when it was last checked, and what came of asking again.
    Screen { slug: "model-look-rest", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-asking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-nothing", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-new", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-out", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-updating", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-early", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-updated", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-silent", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-several", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_look_all) },
    Screen { slug: "model-look-narrow", width: 720., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_accounts) },
    Screen { slug: "model-look-antigravity", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_look_antigravity) },
    Screen { slug: "model-look-names-search", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_look_search) },
    Screen { slug: "model-look-names-starred", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_look_all) },
    Screen { slug: "model-picker-claude-code", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_claude_code) },
    Screen { slug: "model-picker-favourites", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_favourites) },
    Screen { slug: "model-picker-search-all", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_search_all) },
    Screen { slug: "model-picker-row-hover", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_row_hover) },
    Screen { slug: "model-picker-grok-build", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_grok_build) },
    Screen { slug: "model-picker-permissions", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_permissions) },
    Screen { slug: "settings-a-models-picker", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(models) },
    Screen { slug: "model-picker-provider", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(model_picker_provider) },
    Screen { slug: "composer-edited-attachments", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_edited) },
    Screen { slug: "composer-row", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Check the sign-up form once more"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "compaction-running", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "held-box-sessions", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "held-box", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "conversation", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // #5269: the composer as approved, in a session and in a bot's conversation.
    Screen { slug: "suggest-short", width: 1280., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-long", width: 1280., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-taken", width: 1280., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-taken-long", width: 1280., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-dismissed", width: 1280., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-file", width: 1280., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-question", width: 1280., height: 640., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-narrow-short", width: 720., height: 480., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-narrow-long", width: 720., height: 480., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-wide-long", width: 1720., height: 640., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(next_prompt) },
    Screen { slug: "suggest-settings-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-picked", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-signed-out", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-quota", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-elsewhere", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-places", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-narrow-signed-out", width: 720., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "suggest-settings-narrow-quota", width: 720., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "composer5269-session-empty", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_session_empty) },
    Screen { slug: "composer5269-session-typed", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_session_typed) },
    Screen { slug: "composer5269-session-attachments", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_session_attachments) },
    Screen { slug: "composer5269-session-working", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_session_working) },
    Screen { slug: "composer5269-session-notice", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_session_notice) },
    Screen { slug: "composer5269-bot-empty", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_empty) },
    Screen { slug: "composer5269-bot-typed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_typed) },
    Screen { slug: "composer5269-bot-attachments", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_attachments) },
    Screen { slug: "composer5269-bot-working", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_working) },
    Screen { slug: "composer5269-bot-notice", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_notice) },
    Screen { slug: "composer5381-bot-no-context", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(composer_bot_no_context) },
    // #949: a failed step, closed (one short line) and opened (all it said).
    // #5631: a conversation at its agent's usage limit: three waiting (one from another agent), none
    // waiting, waiting for you (an account that can cost money; a gone folder), after it went on, a
    // narrow window, and the row opened to the agent's own words.
    Screen { slug: "limit5631-waiting", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-alone", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-you", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-folder", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-went", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-narrow", width: 600., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-400", width: 400., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-480", width: 480., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "limit5631-opened", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(limit_opened) },
    Screen { slug: "from5631-waiting", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "failed5631-run", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "failed5631-run-open", width: 1280., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "conversation-failed-step", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "conversation-failed-step-open", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[("msg_fail_a", 1), ("msg_fail_b", 0)], walks: 0, attach: &[], panel: None },
    // #950: a subagent under its session, opened: its model and approval said, no choice; one that takes no messages.
    Screen { slug: "conversation-subagent", width: 1280., height: 820., session: Some("ses_sub"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "conversation-subagent-no-messages", width: 1280., height: 820., session: Some("ses_sub"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // #951: a long project's list, "Show more" tapped once: 16 shown, with Show 20 more and Show fewer.
    Screen { slug: "sidebar-show-more", width: 1280., height: 1400., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(show_more_once) },
    // While the agent works, with a draft and messages waiting.
    Screen { slug: "send-while-working", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Also keep the focus on the email field after the error shows"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Replying to two parts of a conversation, each with its answer (0.7's `QuoteList`).
    // The composer owns the page's foot: nothing of the conversation shows in the gap under it (#996).
    Screen { slug: "composer-floor-1129", width: 1280., height: 820., session: Some("ses_lighthouse"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Pictures named in the words as chips (#5116).
    Screen { slug: "picture-chips-1129", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(picture_chips) },
    Screen { slug: "sent-files-one-picture", width: 1100., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sent_files_one_picture) },
    Screen { slug: "sent-files-one-pdf", width: 1100., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sent_files_one_pdf) },
    Screen { slug: "sent-files-both", width: 1100., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sent_files_both) },
    // A sent file that's gone says so on its tile (#5557).
    Screen { slug: "sent-files-gone", width: 1100., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "sent-files-many", width: 1100., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sent_files_many) },
    // Nine pictures alike in name, each named before what was said of it, sent and in the composer:
    // every name beside its comment (#5956); wide and narrow.
    Screen { slug: "sent-files-named", width: 1280., height: 1000., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sent_named_composer) },
    Screen { slug: "sent-files-named-narrow", width: 760., height: 1000., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sent_named_composer) },
    // Quote's reply box under the selection, a picture pasted in it (#5123, #5156).
    Screen { slug: "quote-reply-1129", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(quote_reply) },
    // Ask in side chat: a new side chat with the words quoted (#5123).
    Screen { slug: "side-chat-quote-1129", width: 1400., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(side_chat_quote) },
    Screen { slug: "quotes-answers", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Then run the sign-up tests again"), empty: false, opens: &[], walks: 0, attach: &[], panel: Some(quotes_answered) },
    // Then sent: each answer under its quote in the conversation, in the order written.
    // #5282: a long paste in its own box, folded and whole; long words with nothing pasted, faded.
    Screen { slug: "long-messages", width: 1280., height: 820., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "long-messages-whole", width: 1280., height: 820., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(long_message_whole) },
    Screen { slug: "long-messages-whole-end", width: 1280., height: 820., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(long_message_whole_end) },
    Screen { slug: "long-messages-typed", width: 1280., height: 820., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "long-messages-typed-whole", width: 1280., height: 820., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(long_message_whole_end) },
    Screen { slug: "quotes-sent", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Then run the sign-up tests again"), empty: false, opens: &[], walks: 0, attach: &[], panel: Some(quotes_sent) },
    // #5060, #5107 (`queue.edit`): one sent while it works shows in the conversation with its quiet
    // line, one queued beside it; the same once the agent has it; each open in the composer to
    // change in place; Edit on another while one's open; and an edit the agent beat.
    Screen { slug: "msgfix-sent-waits", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "msgfix-sent-delivered", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "msgfix-queued-editing", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Half a thought, kept for later"), empty: false, opens: &[], walks: 0, attach: &[], panel: Some(msgfix_queued_editing) },
    Screen { slug: "msgfix-sent-editing", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(msgfix_sent_editing) },
    Screen { slug: "msgfix-edit-ask", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(msgfix_edit_ask) },
    Screen { slug: "msgfix-already-went", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(msgfix_already_went) },
    // Yours not yet off this computer, its conversation's computer away: the box's line under each.
    Screen { slug: "not-sent-yet", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The same with an agent that takes nothing partway through its turn: its words, on an empty box too.
    Screen { slug: "send-while-working-finishes", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // A highlighted menu row with a shortcut.
    Screen { slug: "contrast-menu-highlighted", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // What the agent did between its words, grouped: folded to a line (one that failed shows
    // anyway; the one under way on its line), then opened; and messages from other agents as cards.
    Screen { slug: "tool-groups", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "tool-groups-open", width: 1280., height: 1100., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Pictures in a conversation: yours as thumbnails on your messages (one, three, a tall one, a wide
    // one), the agent's larger; and one opened in the viewer.
    Screen { slug: "pictures-yours", width: 1280., height: 1500., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "pictures-viewer", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(open_a_picture) },
    // Files shown by the agent (`kuvo-browser_show_file`, Flow layout): single picture + 3-picture
    // strip, then PDF & Markdown cards, missing tombstones, and a still-loading call.
    Screen { slug: "show-file-pictures", width: 1280., height: 1080., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "show-file-cards", width: 1280., height: 1040., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // A command's output as it prints (#5566), opened by hand: early, busy, just finished; and
    // busy in a folded group of steps, where nothing opens for it (#5812): the line says it runs.
    // The line at a conversation's end while its agent works, and the count a finished turn leaves.
    Screen { slug: "steps-between", width: 1080., height: 1200., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-between-narrow", width: 520., height: 1200., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-between-working", width: 1080., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-between-working-narrow", width: 520., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-changes", width: 1080., height: 1200., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-changes-narrow", width: 520., height: 1200., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-asks", width: 1080., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-asks-narrow", width: 520., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-step", width: 1080., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-step-narrow", width: 520., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-working", width: 1080., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-working-narrow", width: 520., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-many", width: 1080., height: 940., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-many-narrow", width: 520., height: 940., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-one", width: 1080., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-one-narrow", width: 520., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-service-off", width: 1080., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-service-off-narrow", width: 520., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-thought", width: 1080., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-thought-narrow", width: 520., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-keyboard", width: 1080., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps-keyboard-narrow", width: 520., height: 720., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "running-output-early", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[("msg_lo_a1", 1)], walks: 0, attach: &[], panel: None },
    Screen { slug: "running-output-busy", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[("msg_lo_a1", 1)], walks: 0, attach: &[], panel: None },
    Screen { slug: "running-output-done", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[("msg_lo_a1", 1)], walks: 0, attach: &[], panel: None },
    Screen { slug: "running-output-group", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Inline tool-call details in the real conversation view: command, edit, Work Queue update,
    // scheduled & canceled wake-ups, failed call, and an unknown MCP tool.
    Screen { slug: "tool-details", width: 1280., height: 1420., session: Some("ses_dark"), typed: None, empty: false, opens: &[("msg_td_a1", 0), ("msg_td_a1", 1), ("msg_td_a1", 3), ("msg_td_a1", 4), ("msg_td_a1", 7)], walks: 0, attach: &[], panel: None },
    // Unified From / To agent message cards: received message, sent mid-turn outside the step
    // group, sent with waited reply, and a failed send.
    Screen { slug: "agent-messages", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // (A reply with a table wider than the chat: it scrolls sideways.)
    Screen { slug: "chat-wide-table", width: 1080., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // A bot's conversation with every kind of message line, collapsed but a question still
    // waiting; and the same with one opened.
    Screen { slug: "message-lines", width: 1280., height: 1180., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(message_lines_asking) },
    Screen { slug: "message-lines-opened", width: 1280., height: 1180., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(message_lines_opened) },
    Screen { slug: "text-overflow", width: 1080., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "work-item-hover", width: 1080., height: 760., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "reply-items", width: 1080., height: 760., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(hover_reply) },
    // Items named in bold, italic and struck words, in a paragraph and a table.
    Screen { slug: "reply-items-formatted", width: 1080., height: 760., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(hover_formatted) },
    // (#5528) A window so narrow an item's chip is wider than the line: a box on each line it's on.
    Screen { slug: "reply-items-narrow", width: 400., height: 760., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The same, the pointer on the chip in its words: the item's hover card.
    Screen { slug: "reply-items-hover", width: 1080., height: 760., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "agent-letters", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(agent_letters) },
    // Selecting text (`kuvo_ui/src/selection.rs`): across a paragraph, inside a code block, across
    // messages, the right-click menu over a selection, and a drag in three steps.
    Screen { slug: "select-paragraph", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(select_paragraph) },
    Screen { slug: "select-code", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(select_code) },
    Screen { slug: "select-across", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(select_across) },
    Screen { slug: "select-menu", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(select_paragraph) },
    Screen { slug: "message-hover-yours", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "message-hover-agent", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "select-finished", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "select-drag-1", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(reveal_drag_anchor) },
    Screen { slug: "select-drag-2", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(reveal_drag_anchor) },
    Screen { slug: "select-drag-3", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(reveal_drag_anchor) },
    Screen { slug: "landing", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Every computer in one window: devbox's sessions under their project; devbox switching to a
    // new release; devbox off a while.
    Screen { slug: "sessions-all-computers", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "sessions-computer-updating", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "sessions-computer-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Runs on beside the model in a new session's composer, devbox away (closed, then open), and a
    // computer's settings under Computers › that computer.
    Screen { slug: "runs-on", width: 1280., height: 820., session: None, typed: Some("Look at the deploy logs"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "runs-on-open", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(runs_on_open) },
    Screen { slug: "computer-settings", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_settings) },
    Screen { slug: "asking", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-why", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-code", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-open", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-folded", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-several", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-code", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-code-open", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-gone", width: 1340., height: 840., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-narrow", width: 640., height: 760., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-narrow-open", width: 640., height: 760., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asked-page-away", width: 1340., height: 840., session: Some("ses_releases"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-step", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-away", width: 1280., height: 820., session: Some("ses_releases"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-taken-back", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-typed", width: 1280., height: 820., session: Some("ses_limits"), typed: Some("And write a test for the hea"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-folded", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // What stands on the message box: the question folded and what waits, in one block; and how
    // tall an open one gets.
    Screen { slug: "asking-over-one-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-waiting-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-several-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-six-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-hover-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-focus-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-limit-folded", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-narrow-folded", width: 560., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-open", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-over-side-folded", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(side_chat_asking) },
    Screen { slug: "asking-over-dragging-folded", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "question-low", width: 1000., height: 560., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "question-long", width: 1280., height: 1000., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "question-long-low", width: 1000., height: 560., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "question-title-low", width: 1000., height: 560., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-instead", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-failed", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-change", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-narrow", width: 860.0, height: 700.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-form", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-link", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-page", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-other", width: 1280.0, height: 820.0, session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // What an agent proposes, a skill, in each state of its card.
    Screen { slug: "proposal-bot", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-all", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-held", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-changed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-changed-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-cut-short", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-failed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-failed-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-created", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-first-done", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-first-done-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-first-stopped", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-delete", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-team", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-team-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-team-out", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-team-one", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-team-part", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-team-created", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bot-suggested", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bot-suggested-narrow", width: 620., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bot-suggested-no", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bots-changed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bots-changed-narrow", width: 620., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bots-changed-past", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bots-changed-undone", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-bot-not-created", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-new", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-new-edited", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-new-narrow", width: 860., height: 700., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-change", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-change-whole", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-since", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-theirs", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-by-hand", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-by-hand-changed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-adding", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-name-taken", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-not-saved", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-added", width: 1280., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-saved", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-job-changed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-not-added", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-left", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-left-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-setting", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-setting-delete", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skill-from", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skill-from-all", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skills-from", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skills-from-one", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skills-from-added", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skill-update", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skill-turn-on", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skill-restore", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-connect", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-connected", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-sign-in", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-key", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-open", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-open-added", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-command", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-away", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-turn-on", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-turn-off", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-turn-off-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-remove", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-removed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-kept", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-skills-from-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-service-command-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "changed-market", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-move", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-move-away", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-report-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-report-plain", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-report", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Where what you answered lands.
    Screen { slug: "landed-answer", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "landed-answer-narrow", width: 760., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "landed-changing", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "landed-lines", width: 1280., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "landed-lines-narrow", width: 760., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Asked a long question, and an answer it gave to a session's two.
    Screen { slug: "landed-long", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "landed-long-narrow", width: 760., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "landed-steps", width: 1280., height: 900., session: Some("ses_dark"), typed: None, empty: false, opens: &[("m2", 1)], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-elsewhere", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-setting-gone", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-setting-away", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-setting-since", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "proposal-setting-since-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "changed-settings", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "changed-settings-narrow", width: 760., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // What the box asks itself: an item from the vault.
    Screen { slug: "asking-project", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-project-folder", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // A command a bot runs with vault items: one card for the command and its items (#5655).
    Screen { slug: "asking-vault-key", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault-no-key", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-empty", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-filled", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-saving", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-renaming", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-taken", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-kept", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-refused", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-untold", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-sign-in", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-several", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-long", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-locked", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-older", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-taken-back", width: 1100., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-narrow", width: 760., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-narrow-taken", width: 760., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-saved", width: 1100., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-save-declined", width: 1100., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault-run", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault-run-on", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault-run-on-narrow", width: 760., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault-run-long", width: 1280., height: 900., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asking-vault-run-mode", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "questions-folded", width: 1280., height: 820., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "questions-narrow", width: 860.0, height: 700.0, session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "questions", width: 1280., height: 820., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "question", width: 1280., height: 820., session: Some("ses_cms"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "narrow", width: 860., height: 760., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "steps", width: 1280., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[("msg_s2", 2), ("msg_s5", 2), ("msg_s5", 4)], walks: 0, attach: &[], panel: None },
    Screen { slug: "walking", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 3, attach: &[], panel: None },
    Screen { slug: "attached", width: 1280., height: 820., session: Some("ses_dark"), typed: Some("This is how the settings look in dark mode now: the cards blend into the page."), empty: false, opens: &[], walks: 0, attach: &["shots/theme-dark.png", "kuvo_ui/src/theme.rs"], panel: None },
    Screen { slug: "files", width: 1280., height: 820., session: Some("ses_lighthouse"), typed: Some("Look at @Form"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "agents", width: 1280., height: 820., session: Some("ses_lighthouse"), typed: Some("Ask &"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "empty", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "changes", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    // A merge under way in its folder: said over its files.
    Screen { slug: "changes-underway", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    Screen { slug: "diff", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(diff) },
    Screen { slug: "discard", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(discard) },
    Screen { slug: "tree", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(tree) },
    Screen { slug: "tree-shown-folder", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(shown_folder) },
    Screen { slug: "file", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(file) },
    Screen { slug: "branches", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(branches) },
    Screen { slug: "worktree", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(branches) },
    Screen { slug: "pull-request", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pull_request) },
    Screen { slug: "panel-narrow", width: 860., height: 760., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    // The side panel (#796), each tab as it shows, as draft 1 drew them.
    Screen { slug: "panel-browser", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-tabs", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-titles", width: 1340., height: 1060., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser_narrow) },
    Screen { slug: "panel-browser-new", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-passkey", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    // Your own password prompts, under the address bar (#966).
    // A page wider than the panel, cut off at 100% and fitted, with its zoom's menu, and with the panel filling the window.
    Screen { slug: "panel-browser-wide-cut", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-wide-fits", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-wide-zoom", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-wide-filled", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    // The panel filling the window while the conversation waits on you, in a narrow window, and a tab's menu.
    Screen { slug: "panel-filled-asking", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    Screen { slug: "panel-filled-narrow", width: 740., height: 760., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    Screen { slug: "panel-tab-menu", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_side_and_changes) },
    Screen { slug: "panel-browser-save-password", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-browser-use-password", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_browser) },
    Screen { slug: "panel-terminal", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_terminal) },
    Screen { slug: "panel-terminal-refused", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_terminal) },
    Screen { slug: "panel-terminal-ended", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_terminal) },
    Screen { slug: "panel-new-tab", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_new_tab) },
    Screen { slug: "panel-file-markdown", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_markdown) },
    Screen { slug: "panel-file-selected", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_selected) },
    Screen { slug: "panel-file-source-selected", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_source_selected) },
    Screen { slug: "panel-file-source", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_source) },
    Screen { slug: "panel-file-csv", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_csv) },
    Screen { slug: "panel-file-picture", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_picture) },
    Screen { slug: "panel-file-unknown", width: 1600., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file_unknown) },
    Screen { slug: "panel-file", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_file) },
    Screen { slug: "panel-changes", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(changes) },
    Screen { slug: "panel-process", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_process) },
    Screen { slug: "panel-subagents", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_subagents) },
    Screen { slug: "panel-subagent-detail", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_subagent_detail) },
    Screen { slug: "panel-side-chat", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_side_chat) },
    // A side chat is a session of its own beside the conversation (#5639): mid-answer, a tool row
    // still running; and with a picture sent, its long answer above the composer, a picture
    // attached to the next.
    Screen { slug: "side-chat-working-5639", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_side_chat) },
    Screen { slug: "side-chat-picture-5639", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(side_chat_picture) },
    Screen { slug: "panel-many-tabs", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_many_tabs) },
    Screen { slug: "panel-bot-chat", width: 1340., height: 840., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_bot_chat) },
    Screen { slug: "panel-bot-side-chat", width: 1340., height: 840., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_bot_side_chat) },
    // The areas (`areas.rs`): Sessions with what needs you on top, each
    // other area with a row picked, a narrow window folded and opened, and the first run.
    Screen { slug: "area-sessions", width: 1280., height: 820., session: Some("ses_limits"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "area-bots", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "titlebar-bots-folded", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots_folded) },
    Screen { slug: "titlebar-session", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "sidebar-long-computer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue) },
    Screen { slug: "sidebar-wide", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "sidebar-narrow-sessions", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "sidebar-narrow-bots", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "titlebar-session-folded", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sidebar_folded) },
    Screen { slug: "area-queue", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue) },
    Screen { slug: "area-computers", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computers) },
    Screen { slug: "area-settings", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "area-narrow", width: 760., height: 760., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "area-narrow-open", width: 760., height: 760., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sessions_out) },
    Screen { slug: "area-first-run", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: None },
    // Bots (`kuvo/src/bots`): a bot's page, its conversation, New Bot, each sheet, a bot waiting
    // for another computer, a narrow window and the first run.
    Screen { slug: "bot-edit-top", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-edit-scrolled", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-edit-name", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_rename) },
    Screen { slug: "bot-edit-avatar-hover", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-edit-long-personality", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-edit-personality-picker", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-edit-all-options", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    // Delete Bot hovered, its fill the card's shape (#5327); the title bar in a wide window, back
    // and forward at the sidebar side's end (#5315); a priority mark's tooltip and the queue's
    // total (#5174, #5173); a long Chats list, open and folded (#5170).
    // Batch 2: the last icon-only marks' tooltips (#5174); sub-items under their parent and an
    // item's Related (#5247); Remove Project (#5169); the sidebar's sections (#5178); Chats' + and
    // Move to Project (#5204).
    Screen { slug: "tooltip-bot-mark", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "tooltip-computer-dot", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "queue-sub-items-nested", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    // #5493: the pill row, narrow, with the last status chosen from elsewhere: its pill scrolls into view.
    Screen { slug: "queue-active-pill", width: 640., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "queue-sub-items-folded", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_sub_items_folded) },
    Screen { slug: "queue-item-related", width: 1000., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_related) },
    Screen { slug: "remove-project-confirm", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_project_confirm) },
    // The box's words for Remove Project, with its choice to delete the folder too, picked (#5344).
    Screen { slug: "remove-project-delete-folder", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_project_delete_folder) },
    // A project in a long temporary folder (#5450); the same where its folder can't go to the Trash.
    Screen { slug: "remove-project-folder-kept", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_project_long_path) },
    Screen { slug: "remove-project-long-path", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_project_long_path) },
    // Another computer's project, removed from here (#5451): there, and away.
    Screen { slug: "remove-project-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_project_elsewhere) },
    Screen { slug: "remove-project-elsewhere-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_project_elsewhere) },
    // A rented computer that sleeps: what was confirmed wakes it, it didn’t wake, and it’s up and says
    // something else than what was confirmed (`asleep_asks`, `asleep_confirms`).
    Screen { slug: "asleep-move-idle", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-move-waking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-move-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-move-again", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-move-sessions-idle", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-move-sessions-again", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The side panel beside a sleeping sandbox's conversation, and Runs on with it.
    Screen { slug: "standby-panel-open", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(standby_panel_open) },
    Screen { slug: "standby-panel-waking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "standby-panel-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "standby-runs-on", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(runs_on_open) },
    Screen { slug: "asleep-remove-idle", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-remove-waking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-remove-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-remove-again", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-delete-waking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-delete-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-delete-again", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-models-idle", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-models-waking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "asleep-models-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "chat-move-to-project", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bot-delete-row-hover", width: 1280., height: 1180., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "titlebar-wide", width: 1920., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "titlebar-wide-folded", width: 1920., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sidebar_folded) },
    Screen { slug: "queue-priority-tooltip", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "sidebar-chats-long", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "sidebar-chats-folded", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chats_folded) },
    // The old message cards, as main draws them now: a session's question (#5306), a send to a
    // session with dots in its name (#988), and a send the box refused (#5050).
    Screen { slug: "old-cards-lines", width: 1280., height: 1000., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(message_lines_asking) },
    // Docs deleted from its page: the bot below it picked (#5335).
    Screen { slug: "bot-deleted-next-picked", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_deleted) },
    Screen { slug: "bot-page", width: 1280., height: 1180., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-page-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-move-row", width: 1280., height: 1180., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-move-menu", width: 1280., height: 1180., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_menu) },
    // (#989) Mira busy: every computer's reason the same, said once over them.
    Screen { slug: "bot-move-menu-busy", width: 1280., height: 1180., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_menu) },
    Screen { slug: "bot-move-confirm", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_confirm) },
    // A bot with sessions of its own, which it can take along: each state of its tick.
    Screen { slug: "bot-move-sessions-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-on", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-one", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-staying", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-many", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-all-stay", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-settings", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-changed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-none-left", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-sending", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions) },
    Screen { slug: "bot-move-sessions-done", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_sessions_done) },
    // #5645: a bot with two side chats: they come along, said in the sheet; a computer too old to
    // take them says so in the menu.
    Screen { slug: "bot-move-sides-confirm-5645", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_confirm) },
    Screen { slug: "bot-move-sides-menu-5645", width: 1280., height: 1180., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_menu) },
    // #5643: side chat tabs named after their sessions, a long one shortened.
    Screen { slug: "side-chat-tabs-5643", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel_side_chat_named) },
    // #5694: the open items without a label, a row of their own under Labels, and its list.
    Screen { slug: "queue-no-label-5694", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_no_label) },
    Screen { slug: "bot-move-moving", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    // A bot in its place before, during and after its move, in the list and among the pins.
    Screen { slug: "bot-move-place-before", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-place-moving", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-place-there", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-place-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-place-pinned-before", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-place-pinned-moving", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-place-pinned-there", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_place) },
    Screen { slug: "bot-move-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_result) },
    Screen { slug: "bot-move-done", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_result) },
    Screen { slug: "bot-quiet", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_quiet) },
    // A bot's page on another computer: being read, nobody answering, not opened there, asked
    // again, offline before it was ever read, and read.
    Screen { slug: "bot-page-there-reading", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-page-there-unanswered", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bot-page-there-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_page_there) },
    Screen { slug: "bot-page-there-retrying", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_page_there) },
    Screen { slug: "bot-page-there-offline", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_page_there) },
    Screen { slug: "bot-page-there-opened", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_page_there) },
    Screen { slug: "bot-chat", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat) },
    // New Bot, in every state (`bot_new`).
    Screen { slug: "bot-new", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-looks", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-named", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-suggestion", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-files", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-making", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-failed", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-refused", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-loading", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-unread", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-no-model", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-long", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-model-picker", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-one-computer", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-older", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-narrow", width: 560., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-narrow-typed", width: 560., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-narrow-looks", width: 560., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-narrow-long", width: 560., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    Screen { slug: "bot-new-short", width: 1280., height: 400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_new) },
    // Import Bots (#831): full 3-step flow (01–08b), Details and ZIP.
    Screen { slug: "import-01-choose", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_page) },
    Screen { slug: "import-02-bringing-over", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_apply_now) },
    Screen { slug: "import-03-done", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_apply_now) },
    Screen { slug: "import-04-done-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_apply_now) },
    Screen { slug: "import-05-add-key", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_add_key) },
    Screen { slug: "import-06a-one-bot-before", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_page) },
    Screen { slug: "import-06b-one-bot-during", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_apply_now) },
    Screen { slug: "import-06c-one-bot-after", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_apply_now) },
    Screen { slug: "import-07-bot-chat", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_bot_chat) },
    Screen { slug: "import-08-month-later", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_page) },
    Screen { slug: "import-08b-month-later-nothing-new", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_page) },
    Screen { slug: "import-page", width: 1280., height: 1240., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_page) },
    Screen { slug: "import-page-details", width: 1280., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_page_details) },
    Screen { slug: "import-zip", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(import_zip) },
    Screen { slug: "bot-rename", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_rename) },
    // A bot's page while its computer is slow, silent, away, or asleep and woken (`bot_on_devbox_states`).
    Screen { slug: "bot-on-devbox-work-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-work-slow", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-work-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-away-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-asleep", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-waking-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-unwoken-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-job-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-away-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-asleep", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-waking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-unwoken", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-slow", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-memory-asleep", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-waking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-unwoken", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-away-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-settings-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-settings-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-settings-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-settings-away-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-settings-asleep", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-loading-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-work-slow-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox_held) },
    Screen { slug: "bot-on-devbox-work-failed-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-away-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-away-none-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-asleep-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-waking-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-asleep-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-waking-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-settings-away-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    // Job: read, written on, and what can become of a change (`bot_job_states`).
    Screen { slug: "bot-job", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-scrolled", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-edit", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-edit-scrolled", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-draft", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-saving", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-conflict", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-discarded", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-edit-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-draft-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-conflict-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-discarded-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-none-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    Screen { slug: "bot-job-away-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_job) },
    // Its Work and Settings, whole and with what can go otherwise (`bot_work_states`).
    Screen { slug: "bot-work", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-many", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-all", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-all-foot", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-older-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-cancel", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-cancelling", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-paused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-paused-ask", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-paused-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-paused-ask-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-partial", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-queue-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-long", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-all-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-cancel-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-none-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-partial-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-work-long-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-settings", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-settings-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work_loading) },
    Screen { slug: "bot-settings-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-settings-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_work) },
    Screen { slug: "bot-on-devbox-work-away-many", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-away-many-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-work-away-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-job-away-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    Screen { slug: "bot-on-devbox-memory-away-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_on_devbox) },
    // Its Memory: the notes, one read and one written, what the bot changed meanwhile, and what
    // can't be shown or saved now (`bot_memory_states`).
    Screen { slug: "bot-memory", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-open", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-scrolled", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-edit", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-draft", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-conflict", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-removed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-discarded", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-lost", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory_loading) },
    Screen { slug: "bot-memory-text-coming", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-older", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-stale", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-partly", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-away-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-one", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-open-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-edit-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-conflict-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-discarded-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-failed-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-away-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-gone", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-gone-two", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-changed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-unsure", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-text", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-partly", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-gone-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-changed-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-none-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-away-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-memory-find-open-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_memory) },
    Screen { slug: "bot-look", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_look) },
    Screen { slug: "bot-delete", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_delete) },
    Screen { slug: "bot-held", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_held) },
    // A bot on another computer, its conversation open: the title names it.
    Screen { slug: "bot-chat-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat_elsewhere) },
    Screen { slug: "bot-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_elsewhere) },
    Screen { slug: "bot-elsewhere-delete", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_elsewhere_delete) },
    Screen { slug: "bot-unfinished-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_elsewhere) },
    Screen { slug: "bot-unfinished-here", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_unfinished_here) },
    Screen { slug: "bot-waiting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_waiting) },
    Screen { slug: "bot-none", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "bot-narrow", width: 550., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_narrow) },
    Screen { slug: "bot-first-run", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    // A session answering its group chat's leader, including both member stacks.
    Screen { slug: "group-chat-live", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    // Waiting for a member; its result with what it asks; answered, who does what; handed out.
    Screen { slug: "group-chat-files", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-waits", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-offline", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-limit", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-working-pointed", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-leaders", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-stale", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-leaders-narrow", width: 760., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-leader-missing", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-leader-failed", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-waits-narrow", width: 760., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-asks", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-long-result", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-split", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-handed-out", width: 1180., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-chat-asks-narrow", width: 760., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "group-first-run", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    // The Work Queue (`kuvo/src/queue`): the queue under each scope, filtered and searched, an
    // item's page and its chips' menus, New Item with each of its menus, and the labels' sheets.
    Screen { slug: "queue", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "queue-row-hover", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_row_hover) },
    Screen { slug: "queue-loading", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_loading) },
    // Its computer started again while the Work Queue was open: loading, in its words, and the
    // sidebar's dots as last checked, until it answers.
    Screen { slug: "queue-starting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    // Its saved list is gone: what the only computer offers, its question, a failure and what's
    // there after; and where another computer may have it.
    Screen { slug: "queue-missing", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "queue-missing-narrow", width: 850., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "queue-missing-asks", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_missing_asks) },
    Screen { slug: "queue-missing-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_missing_starts) },
    Screen { slug: "queue-missing-started", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_missing_starts) },
    Screen { slug: "queue-missing-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    // Create or Send pressed while a picture is still being added; and one that can't be.
    Screen { slug: "queue-paste-new-waits", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new) },
    Screen { slug: "queue-paste-new-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new) },
    Screen { slug: "queue-paste-comment-waits", width: 1280., height: 1700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-paste-comment-failed", width: 1280., height: 1700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-status", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_status) },
    Screen { slug: "queue-label", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_label) },
    Screen { slug: "queue-label-status", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_label_status) },
    Screen { slug: "queue-done", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_done) },
    // The Filter menu’s faces: bots here and elsewhere, one whose computer is off.
    Screen { slug: "queue-filter-menu", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "queue-filtered", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_filtered) },
    Screen { slug: "queue-search", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_search) },
    Screen { slug: "queue-item", width: 1280., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-long-title", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-long-title-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-status", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_status) },
    Screen { slug: "queue-item-labels", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_labels) },
    Screen { slug: "queue-item-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_elsewhere) },
    Screen { slug: "queue-item-done", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_done) },
    Screen { slug: "queue-new", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new) },
    Screen { slug: "queue-new-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_empty) },
    Screen { slug: "queue-new-picture", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_picture) },
    Screen { slug: "queue-new-enlarged", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_enlarged) },
    Screen { slug: "queue-edit-pictures", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_edit) },
    Screen { slug: "queue-item-hover-card", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-status-tooltip", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-references", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-links", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-link-item", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_link_item) },
    Screen { slug: "queue-collapsed-lanes", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_collapsed_lanes) },
    Screen { slug: "queue-new-status", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_status) },
    Screen { slug: "queue-new-priority", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_priority) },
    Screen { slug: "queue-new-assignee", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_assignee) },
    Screen { slug: "queue-new-due", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_due) },
    Screen { slug: "queue-new-labels", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_labels) },
    Screen { slug: "queue-new-no-labels", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_labels) },
    Screen { slug: "queue-new-many-labels", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_labels) },
    Screen { slug: "queue-edit", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_edit) },
    Screen { slug: "queue-label-new", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_label_new) },
    Screen { slug: "queue-label-edit", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_label_edit) },
    Screen { slug: "queue-label-remove", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_label_remove) },
    Screen { slug: "queue-refused", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_refused) },
    Screen { slug: "queue-first-run", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(queue_all) },
    Screen { slug: "queue-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_narrow) },
    Screen { slug: "queue-item-narrow", width: 760., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_narrow) },
    Screen { slug: "queue-new-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_new_narrow) },
    // The item page (#828): its columns, wide and narrow; its description written in place; its
    // activity with comments, a reply and a picture; and the list's rows with an item at work.
    Screen { slug: "wq1128-item", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_from_list) },
    Screen { slug: "wq1128-item-narrow", width: 800., height: 1300., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_from_list) },
    Screen { slug: "wq1128-describe", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_describe) },
    Screen { slug: "wq1128-activity", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_activity) },
    Screen { slug: "wq1128-rows", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_lanes) },
    Screen { slug: "wq1128-rows-progress", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_progress) },
    // Computers (`kuvo/src/computers.rs`): all of them, only this Mac, a long list, a computer's
    // page (this one, one at work, one away, one older, one shared), Add a Machine, a narrow window.
    Screen { slug: "computers", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    // #5368 (2A) and #5112 (1B): Computers as one quiet list with sandboxes among them, a computer's
    // pages (this Mac, away, behind, a sandbox), Plans, the wait, signing in, Account, the card.
    Screen { slug: "c2a-computers", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(c2a_all) },
    Screen { slug: "c2a-mac", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "c2a-away", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_away) },
    Screen { slug: "c2a-behind", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computers) },
    Screen { slug: "c2a-sandbox", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(c2a_sandbox) },
    // #5065: a rented sandbox as its box says it: on standby (available), waking where it was
    // opened, its plan ended (the days to export, the banner, the export), and a granted plan.
    Screen { slug: "r5065-standby", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "r5065-renewal-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_page) },
    Screen { slug: "r5065-standby-page", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_page) },
    // A rented sandbox's page, the same one however it stands (`-unread`: nothing of it was read
    // here before), and an ordinary computer's that's away or being reached.
    Screen { slug: "sandbox-page-asleep", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-unread", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-storage-unread", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-waking", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-waking-unread", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-slow", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-unwoken", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-unwoken-unread", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-updating", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-connecting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-woken", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-awake", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-ended", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "sandbox-page-away-connecting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "r5065-waking-row", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "r5065-granted", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_page) },
    Screen { slug: "r5065-waking", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_waking) },
    Screen { slug: "r5065-delayed", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_delayed) },
    Screen { slug: "r5065-wake-failed", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_wake_failed) },
    Screen { slug: "r5065-files-waking", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_files_waking) },
    Screen { slug: "r5065-terminal-wake-failed", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_terminal_wake_failed) },
    // A session's project put on another computer: getting it ready with the .env choice, a key missing, and
    // its changes brought back, as its box says them (`project` on its page).
    Screen { slug: "project-place-ready", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "project-place-key", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "p1b-plans", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1b-plans-picked", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_picked) },
    // A narrow window: the preview under the words, the cards two to a row.
    Screen { slug: "p1b-plans-narrow", width: 900., height: 2100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1b-plans-yearly", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_yearly) },
    Screen { slug: "p1b-sign-in", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1b-waiting", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1b-declined", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_declined) },
    // Computers from Kuvo beside the rings: a wide column, the usual one, the narrowest, the strip, no plan connected.
    Screen { slug: "p1-cloud-wide", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "p1-cloud-many", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "p1-cloud-narrow", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "p1-cloud-strip", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "p1-cloud-no-plan", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: None },
    // The two switches: neither, only the work licence, only sandboxes, and both on sale.
    Screen { slug: "p1-sold-neither-plans", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-sold-neither-account", width: 1280., height: 640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-sold-licence-plans", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-sold-licence-account", width: 1280., height: 640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-sold-sandboxes-plans", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-sold-sandboxes-account", width: 1280., height: 640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-sold-both-plans", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-sold-both-account", width: 1280., height: 640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-sold-licence-plans-narrow", width: 760., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-sold-licence-plans-signed-out", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-sold-licence-account-signed-out", width: 1280., height: 640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    // A sandbox reserved while it's paid for: each way its spot can stand.
    Screen { slug: "p1-spot-waiting", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-spot-last-minute", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-spot-ended", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-spot-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-spot-sold-out", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-spot-offline", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_declined) },
    Screen { slug: "p1-spot-paid-late", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_declined) },
    Screen { slug: "p1-spot-waiting-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-spot-expired", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_declined) },
    Screen { slug: "p1-spot-let-go", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_let_go) },
    // Someone with a work licence of their own: before buying a plan that includes one, and as it's paid. Then a Medium's change, where Small has none.
    Screen { slug: "p1-own-licence-plans", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-own-licence-plans-narrow", width: 760., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-own-licence-paying", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1-change-licence", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_change) },
    buy_screen("p1-several-cancel", false, p1_several_cancel),
    buy_screen("p1-several-cancelled", false, p1_several_page),
    buy_screen("p1-several-change", false, p1_several_change),
    buy_screen("p1-several-change-narrow", true, p1_several_change),
    buy_screen("p1-change-billing", false, p1_change_billing),
    buy_screen("p1-change-billing-narrow", true, p1_change_billing),
    buy_screen("p1-change-unread", false, p1_change_billing),
    // Add a Computer while computers from Kuvo are sold, and while they aren't.
    Screen { slug: "p1-add-computer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_add_computer) },
    Screen { slug: "p1-add-computer-narrow", width: 640., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_add_computer) },
    Screen { slug: "p1-paused-add-computer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_add_computer) },
    // A checkout Kuvo Account refuses: one already open (a service before reservations), and too many in a short time, each said in the bar.
    Screen { slug: "p1b-hold-open", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1b-too-many-holds", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_buy) },
    Screen { slug: "p1b-change", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_change) },
    Screen { slug: "p1-account", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-account-licence", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-account-signed-out", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    // Not on sale yet: Settings › Kuvo Account signed out, and Plans while sales are paused, signed
    // out and signed in (after joining the waitlist).
    Screen { slug: "p1-paused-account-signed-out", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_account) },
    Screen { slug: "p1-paused-plans-signed-out", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    // What people see first, on a 1440×900 window: everything without scrolling.
    Screen { slug: "p1-paused-plans-1440", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-paused-plans-signed-in", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_paused_waitlisted) },
    // A grant's size on sale beside two not on sale yet, the licence not on sale either.
    Screen { slug: "p1-paused-plans-granted", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "p1-card-none", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1_card) },
    Screen { slug: "computers-alone", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "small1128-joining-started", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "small1128-joining-waiting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "small1128-joining-trying", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "computers-many", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "computer-this", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    // A computer from before backups to another computer were retired, still saying its backup row: not drawn.
    Screen { slug: "computer-page", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computers) },
    Screen { slug: "computer-away", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_away) },
    Screen { slug: "computer-older", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_older) },
    Screen { slug: "computer-shared", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_shared) },
    buy_screen("c4-buy-paused", false, p1b_plans),
    buy_screen("c4-buy-narrow-paused", true, p1b_plans),
    buy_screen("c4-buy-monthly-1", false, buy_plans::<false, 1>),
    buy_screen("c4-buy-yearly-1", false, buy_plans::<true, 1>),
    buy_screen("c4-buy-yearly-3", false, buy_plans::<true, 3>),
    buy_screen("c4-buy-yearly-10", false, buy_plans::<true, 10>),
    buy_screen("c4-buy-narrow-monthly-1", true, buy_plans::<false, 1>),
    buy_screen("c4-buy-narrow-yearly-1", true, buy_plans::<true, 1>),
    buy_screen("c4-buy-narrow-yearly-3", true, buy_plans::<true, 3>),
    Screen { slug: "c4-plans", width: 1280., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "c4-plans-yearly-three", width: 1280., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(c4_yearly_three) },
    Screen { slug: "c4-plans-narrow", width: 1000., height: 2420., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(p1b_plans) },
    Screen { slug: "computer-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_narrow) },
    // Managing them (Computers A): who leads your setup, renaming in place, changing the main
    // computer, removing one (unlinked or wiped, one that's away), the last one, and after.
    Screen { slug: "computer-rename", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_rename) },
    Screen { slug: "computer-rename-taken", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_rename_taken) },
    Screen { slug: "computer-remove", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_remove) },
    Screen { slug: "computer-remove-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_remove_away) },
    Screen { slug: "remove-kuvo-page", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_page) },
    Screen { slug: "remove-kuvo-search", width: 1280., height: 620., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_search) },
    Screen { slug: "remove-kuvo-only-keep", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_only) },
    Screen { slug: "remove-kuvo-only-all", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_only_all) },
    Screen { slug: "remove-kuvo-stopped", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_only) },
    Screen { slug: "remove-kuvo-app-stays", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_app_stays) },
    Screen { slug: "remove-kuvo-done-keep", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_done_keep) },
    Screen { slug: "remove-kuvo-choose", width: 1280., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_choose) },
    Screen { slug: "remove-kuvo-keep", width: 1280., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_keep) },
    Screen { slug: "remove-kuvo-all", width: 1280., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_all) },
    Screen { slug: "remove-kuvo-dirty", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_dirty) },
    Screen { slug: "remove-kuvo-dirty-ticked", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_dirty_ticked) },
    Screen { slug: "remove-kuvo-main", width: 1280., height: 920., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_main) },
    Screen { slug: "remove-kuvo-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_away) },
    Screen { slug: "remove-kuvo-removing", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_removing) },
    Screen { slug: "remove-kuvo-done", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_done) },
    Screen { slug: "remove-kuvo-done-devbox", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remove_kuvo_done_devbox) },
    // A rented sandbox is cancelled, never removed: its page and its box's Advanced tab.
    Screen { slug: "remove-kuvo-sandbox-page", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(r5065_page) },
    Screen { slug: "computers-removed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computers_removed) },
    // Settings (`kuvo/src/settings`): each section, the search, a section not in this app yet, and
    // each step of signing in.
    // Settings (#5111): each topic and tab.
    Screen { slug: "settings1129-general", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_general) },
    Screen { slug: "settings1129-notifications", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_notifications) },
    Screen { slug: "settings1129-agents", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_agents) },
    Screen { slug: "settings1129-this-mac-overview", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_overview) },
    Screen { slug: "settings1129-this-mac-permissions", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_permissions) },
    Screen { slug: "settings1129-this-mac-projects", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_projects) },
    // New Folder… in the folder chooser (Worktree folder), the name being typed in place.
    Screen { slug: "settings-row-folder-new", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings_folder_new) },
    // (#5799) The Vault as the box describes it now: the integration tokens the Items card's last
    // row, Pause Agents' Use under Agents' Access, Backup under its own heading.
    Screen { slug: "settings5799-vault", width: 1280., height: 1700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings5799_vault) },
    Screen { slug: "settings1129-this-mac-vault", width: 1280., height: 2700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_vault) },
    Screen { slug: "settings1129-this-mac-storage", width: 1280., height: 1700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_storage) },
    // Settings' tabs read whole (#5807), from a box that answers them so: Agents with
    // Models, and Storage, each whole and as it's read (one quiet line, nothing else).
    Screen { slug: "tabs5807-models", width: 1280., height: 1900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_agents) },
    Screen { slug: "tabs5807-models-reading", width: 1280., height: 1900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_agents) },
    Screen { slug: "tabs5807-storage", width: 1280., height: 1700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_storage) },
    // Storage in each state it can be in, wide and narrow, and what it opens.
    Screen { slug: "storage-usual", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-measuring", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-almost-full", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-putting-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-put-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-some-stayed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-nothing", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-more-kinds", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-unread", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-alone", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-alone-list", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-alone-list-picked", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-alone-list-picked-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-usual-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-some-stayed-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-in-use", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-in-use-picked", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-in-use-picked-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-old-sessions", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-old-sessions-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_open) },
    Screen { slug: "storage-older-kuvo", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_on_devbox) },
    Screen { slug: "storage-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(storage_on_devbox) },
    Screen { slug: "tabs5807-storage-reading", width: 1280., height: 1700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_storage) },
    Screen { slug: "settings1129-this-mac-advanced", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_this_mac_advanced) },
    Screen { slug: "settings-devbox-logs", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings_devbox_logs) },
    Screen { slug: "settings1205-advanced-copied", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1205_advanced_copied) },
    Screen { slug: "settings1129-devbox-overview", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_devbox_overview) },
    // #994: a computer's page while it isn't answering: offline (its changes off), a refresh that
    // failed (its changes on), still updating, Try Again under way, tried just now, never read;
    // the Computers list and a computer's page with one away. (Each step after devbox's page is
    // read, below.)
    Screen { slug: "stale994-offline", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale994_devbox) },
    Screen { slug: "stale994-failed", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale994_devbox) },
    Screen { slug: "stale994-updating", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale994_devbox) },
    Screen { slug: "stale994-refreshing", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale994_devbox) },
    Screen { slug: "stale994-tried", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale994_devbox) },
    Screen { slug: "stale994-never", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale994_never) },
    Screen { slug: "stale994-computers", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_this) },
    Screen { slug: "stale994-computer", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(computer_away) },
    Screen { slug: "settings1130-agent-menu", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_agents) },
    Screen { slug: "settings1130-bell", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1130_bell) },
    Screen { slug: "settings1201-search-all", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1201_search_all) },
    Screen { slug: "settings1201-search-none", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1201_search_none) },
    Screen { slug: "bell1201-notices", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell1201_notices) },
    Screen { slug: "bell1202-agents", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell1202_agents) },
    Screen { slug: "bell1202-updating", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell1202_updating) },
    // #5344: an agent's update waiting on devbox, named with its computer; Mark Everything as Read in the
    // Chats header's menu and Mark Project as Read in a project's; a refused send, folded and whole.
    Screen { slug: "bell5382-kept", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell5382_kept) },
    Screen { slug: "bell5534-states", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell5534_states) },
    // A bot's Vault request in the bell, as its computer words it, and the bell once it's answered.
    Screen { slug: "bell-vault-ask", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell_vault_ask) },
    Screen { slug: "bell-offer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell_offer) },
    Screen { slug: "bell-night-request", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell_night_request) },
    // The bell a box words, with each row's time and Update All; and after Clear All, the ask and
    // the update at work left.
    Screen { slug: "bell-times-update-all", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell_times_update_all) },
    Screen { slug: "bell-after-clear-all", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell_after_clear_all) },
    Screen { slug: "bell-vault-answered", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell_vault_answered) },
    Screen { slug: "chip5533-unavailable", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chip5533_unavailable) },
    Screen { slug: "chip5533-picker", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chip5533_picker) },
    Screen { slug: "picker5579-signed-out", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chip5533_picker) },
    // A conversation from the Grok agent Kuvo no longer runs: it reads, and asks for another model.
    Screen { slug: "grok-old-conversation", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chip5533_unavailable) },
    // #993: a conversation on a coding agent removed from its computer, offering Add Back.
    Screen { slug: "remove993-composer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chip5533_unavailable) },
    Screen { slug: "remove993-composer-picker", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chip5533_picker) },
    Screen { slug: "wake5532-replies", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(wake5532_replies) },
    // Who wrote each note: a bot's face, a session's logo, your own with none; and a bot of another
    // computer an item is for.
    Screen { slug: "queue-note-faces", width: 1280., height: 1800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_activity) },
    Screen { slug: "queue-note-faces-narrow", width: 760., height: 2250., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_activity) },
    Screen { slug: "queue-note-faces-hover", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_activity) },
    Screen { slug: "queue-note-faces-editing", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue5261_note_editing) },
    Screen { slug: "queue-note-faces-side", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item) },
    Screen { slug: "queue-item-for-a-bot-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_for_wren) },
    Screen { slug: "queue5261-note-hover", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue_item_activity) },
    Screen { slug: "queue5261-note-editing", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue5261_note_editing) },
    Screen { slug: "queue5261-note-delete", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(queue5261_note_delete) },
    Screen { slug: "sidebar5386-unread-hidden", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sidebar5386_unread_hidden) },
    // #5811: a session's sub-sessions behind its arrow, in each state, wide and narrow.
    Screen { slug: "subs-rest", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-pointer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_pointer) },
    Screen { slug: "subs-keyboard", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_keyboard) },
    Screen { slug: "subs-open", width: 1280., height: 820., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-working", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-waiting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-reply", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-pinned", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-pinned-pointer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_pointer) },
    Screen { slug: "subs-unfolded", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_unfolded) },
    Screen { slug: "subs-unfolded-pointer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_unfolded_pointer) },
    Screen { slug: "subs-twelve", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_unfolded) },
    Screen { slug: "subs-chat", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_chat) },
    Screen { slug: "subs-narrow-rest", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-narrow-pointer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_pointer) },
    Screen { slug: "subs-narrow-unfolded", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_unfolded) },
    Screen { slug: "subs-arrow", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-crowded", width: 1280., height: 1100., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-full", width: 1280., height: 1500., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "subs-full-thirty", width: 1280., height: 2100., session: Some("ses_webhook"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_all) },
    // #5606: a subagent's line under its unfolded conversation, at work as its box says, and only
    // holding a command it left running (not at work: no spinner).
    Screen { slug: "sidebar5606-subagent-at-work", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_signup) },
    Screen { slug: "sidebar5606-subagent-holding-command", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subs_signup) },
    Screen { slug: "bell5344-update-named", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bell5344_update_named) },
    Screen { slug: "projects-menu-read-all", width: 1280., height: 1600., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "project-menu-read", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Another computer's project has its menu too, Remove Project in it (#5451).
    Screen { slug: "project-menu-elsewhere", width: 1280., height: 1600., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Another computer's project has its + too, beside its ••• (#5789): two named alike.
    Screen { slug: "project-plus-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "send-refused-summary", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "send-refused-full", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[("msg_send_a", 2)], walks: 0, attach: &[], panel: None },
    Screen { slug: "send-unconfirmed-full", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(open_unconfirmed_send) },
    Screen { slug: "projects-header-hover", width: 1280., height: 1600., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "remove-project-elsewhere-waiting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "settings1129-search-sleep", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(settings1129_search_sleep) },
    // The rings, each filled with what's left, and a ring's card open beside it.
    Screen { slug: "ring-card", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    // The rings past the room for them, open beside "+2", and one of their cards.
    Screen { slug: "rings-more", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(rings_more) },
    Screen { slug: "rings-more-card", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(rings_more_card) },
    // The box's cards (#952): used up, Codex's resets and its confirm, an
    // agent's many accounts (20, and 4), one before its first reading, and one Google doesn't count.
    Screen { slug: "ring-card-claude-max", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-claude-used-up", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-codex-resets", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_1) },
    // A card's ↻ beside when its numbers were read (#5067), at rest and turning while the box
    // reads them again.
    Screen { slug: "ring-card-refresh", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_1) },
    Screen { slug: "ring-card-refresh-turning", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_refreshing) },
    Screen { slug: "ring-card-codex-confirm", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_confirm) },
    Screen { slug: "ring-card-antigravity-20", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_2) },
    Screen { slug: "ring-card-antigravity-4", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-codex-no-resets", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_1) },
    Screen { slug: "ring-card-pinned", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_pinned) },
    Screen { slug: "ring-card-antigravity-as-of", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    // #5305: its ↻ while Antigravity isn't running: reading (its last numbers kept, the ↻ turning),
    // then read, as the Mac mini's ↻ read it.
    Screen { slug: "ring-card-antigravity-reading", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(first_card_refreshing) },
    Screen { slug: "ring-card-antigravity-read", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    // #5283, #5916: the Ledger: one plan's windows; an agent's plans, a line each, the selected
    // one's details under them at one height: the ring's at first, then another picked; a week used
    // up; a plan not read yet; four plans; twenty, the list scrolling.
    Screen { slug: "ring-card-ledger-one", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_1) },
    Screen { slug: "ring-card-ledger-several", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-ledger-second", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_second) },
    Screen { slug: "ring-card-plans-week-used-up", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-plans-not-read", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_not_read) },
    Screen { slug: "ring-card-plans-four", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-plans-twenty", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_2) },
    // A plan pinned to its agent's ring (#5916): the pin at a line's end, under the pointer; a
    // plan pinned (what's selected stays); a pin waiting for the main computer; a used-up week pinned.
    Screen { slug: "ring-card-pin-pointed", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_pin_pointed) },
    Screen { slug: "ring-card-pin-pinned", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_pin_twenty) },
    Screen { slug: "ring-card-pin-waiting", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_pin_twenty) },
    Screen { slug: "ring-card-plans-week-pinned", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_pin_week) },
    Screen { slug: "rings-one-old", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "ring-card-codex-old-week", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_1) },
    // #6550: every state of a card (`usage_rows::CASES`), each in the same rows.
    Screen { slug: "ring-card-case-claude-reset", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-codex-pause", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-antigravity-old", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-go-one", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-go-two", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-cursor-credits", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-near", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-used-up", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-paused", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-never-read", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-failed", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-signed-out", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-one-older", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-case-refreshing", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(first_card_refreshing) },
    Screen { slug: "ring-card-case-eight-accounts", width: 440., height: 620., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-every-kind-0", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ring-card-every-kind-1", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_1) },
    Screen { slug: "ring-card-every-kind-2", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_2) },
    Screen { slug: "ring-card-every-kind-3", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_3) },
    Screen { slug: "ring-card-every-kind-4", width: 1100., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card_4) },
    Screen { slug: "settings-row-archived", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(row_archived) },
    // Settings › Vault (`kuvo/settings/vault`), a machine's, as your other devices read it: what
    // agents wait for, its items, Pause and activity; an item's Edit and Who Can Use It sheets; Add
    // Item typed into; and the vault locked after a restart.
    // The Vault damaged (`stand_in::settings::vault::Vault::damage`): its card, and Rebuild's question.
    Screen { slug: "settings-vault-damaged-none", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-one", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-several", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-back", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-back-asleep", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-back-several", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-waits", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-asleep", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-elsewhere", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-updating", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-unchecked", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-never", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-card", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-failed", width: 1280., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-damaged-narrow", width: 850., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-first", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-reopened", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-slow", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-failed", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-asleep", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-unanswered", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-locked", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-empty", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-narrow", width: 850., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-paused", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-detail", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_topic_detail) },
    Screen { slug: "settings-vault-topic-away", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_topic_detail) },
    Screen { slug: "settings-vault-topic-many", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-topic-refused", width: 1280., height: 910., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-item", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_item) },
    // GitHub edited while it changed on another computer: read again, what was typed kept (#5844).
    Screen { slug: "settings-vault-edit-collided", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_edit_collided) },
    Screen { slug: "settings-vault-who", width: 1280., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_who) },
    Screen { slug: "settings-vault-who-many", width: 880., height: 480., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_who) },
    Screen { slug: "settings-vault-who-empty", width: 880., height: 620., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_who) },
    Screen { slug: "settings-vault-who-paused", width: 880., height: 680., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_who) },
    Screen { slug: "settings-vault-add", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_add) },
    Screen { slug: "settings-vault-locked", width: 1280., height: 800., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-search", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_search) },
    // Integration Tokens (#5638): each integration's token on each computer that keeps it,
    // managed in Integrations.
    Screen { slug: "settings-vault-integration-tokens", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_tokens) },
    // What its rows open (pressed as a click does: the row's act), and the pointer on a row.
    Screen { slug: "settings-vault-integration-tokens-open-github", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_tokens_open_github) },
    Screen { slug: "settings-vault-integration-tokens-open-sentry", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_tokens_open_sentry) },
    Screen { slug: "settings-vault-integration-tokens-open-integrations", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_tokens_open_from_integrations) },
    // From a Vault row in a short window: the sheet scrolled to that computer's row.
    Screen { slug: "settings-vault-integration-tokens-open-sentry-short", width: 1280., height: 420., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_tokens_open_sentry) },
    Screen { slug: "settings-vault-integration-tokens-open-hover", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_tokens) },
    // A row's own sheet over the Vault (#5961): the token here, hidden and shown, one kept on
    // hetzner, and a sign-in.
    Screen { slug: "settings-vault-token", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_token) },
    Screen { slug: "settings-vault-token-shown", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_token_shown) },
    Screen { slug: "settings-vault-token-elsewhere", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_token_elsewhere) },
    Screen { slug: "settings-vault-token-sign-in", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_token_sign_in) },
    // An item only another computer holds (#5646): edited from here; refused while that computer
    // isn't answering; and its row while it's away.
    // Show on a saved value (#5588): before the check, after it's cancelled (nothing shown, nothing
    // said), where it can't ask (one quiet line), and shown; and one kept only on another computer.
    Screen { slug: "settings-vault-show-before", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault2_show_before) },
    Screen { slug: "settings-vault-show-cancelled", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault2_show_cancelled) },
    Screen { slug: "settings-vault-show-cant-ask", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault2_show_cant_ask) },
    Screen { slug: "settings-vault-show-shown", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault2_show_shown) },
    Screen { slug: "settings-vault-only-elsewhere", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_held_edit) },
    Screen { slug: "settings-vault-held-edit", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_held_edit) },
    Screen { slug: "settings-vault-held-unanswered", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_held_unanswered) },
    Screen { slug: "settings-vault-held-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_held_row) },
    Screen { slug: "settings-vault-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-public-key", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_public_key) },
    Screen { slug: "settings-vault-ssh-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_ssh_refused) },
    Screen { slug: "settings-vault-ssh-ok", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_ssh_ok) },
    Screen { slug: "settings-vault-ssh-make", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_ssh_make) },
    Screen { slug: "settings-vault-import-explain", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_import_explain) },
    Screen { slug: "settings-vault-import-asking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-import-done", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-import-why", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_import_why) },
    Screen { slug: "settings-vault-import-denied", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "settings-vault-narrow", width: 760., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    // The Vault page (#5656): each approved picture as the app draws it, then states beyond them.
    Screen { slug: "vault6-01-three-items", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-02-twenty-four-items", width: 1280.0, height: 2900.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-03-empty", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-04-add-menu", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-05-add-api-key", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-06-add-api-key-from-ask", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-07-who-can-use-only-some", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-08-add-file", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-09-add-note", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-10-import-choose", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-11-import-pick", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-12-import-done", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-13-import-encrypted", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-14-export", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-15-export-done", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    // Who may use an item, with bots on three computers (#7087): a few, or 32.
    Screen { slug: "vault6-p-few", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-p-few-only-here", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-p-few-missing", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-p-many", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-p-many-found", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-p-item", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-p-item-add", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-two-hundred", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-narrow", width: 760.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-long-names", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-file-too-big", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-file-empty", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-import-refused", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    Screen { slug: "vault6-x-import-kinds", width: 1280.0, height: 960.0, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(vault_list) },
    // Settings › Agents (`kuvo/settings/agents`), as the real box answered it: the built-in agents
    // and yours with how each is used, Claude Code's to import, one's editor and New Agent's.
    Screen { slug: "settings-agents", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(agents_list) },
    Screen { slug: "settings-agents-edit", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(agents_edit) },
    Screen { slug: "settings-agents-new", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(agents_new) },
    Screen { slug: "settings-agents-narrow", width: 760., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(agents_list) },
    Screen { slug: "settings-a-yours", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours) },
    // #5509: where the auto-archive rows are: Usage before, the Agents topic after.
    Screen { slug: "settings-usage-archive", width: 1280., height: 2300., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage_page) },
    Screen { slug: "settings-yours-agents", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_agents) },
    Screen { slug: "settings-yours-voice", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_voice) },
    Screen { slug: "settings-yours-general", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_general) },
    Screen { slug: "settings-yours-notifications", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_notifications) },
    Screen { slug: "conversation-text-small", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Can you also check the form on a narrow phone screen, and say what wraps?"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "conversation-text-larger", width: 1280., height: 820., session: Some("ses_signup"), typed: Some("Can you also check the form on a narrow phone screen, and say what wraps?"), empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // A file of this Mac's, with the editor picked in General.
    Screen { slug: "file-open-in", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(file_open_in) },
    Screen { slug: "settings-a-yours-later", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(yours_later) },
    Screen { slug: "settings-a-clock", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(clock) },
    Screen { slug: "settings-no-whose-line", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(clock) },
    // The coding agents not running (PROTOCOL.md, "The coding agents' state"): Usage,
    // the rings (their card open) and the line over a conversation's composer.
    Screen { slug: "agents-usage-down", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "agents-usage-restarting", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "agents-rings-down", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "agents-rings-restarting", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // One standard for warnings and errors (#339): each placement in the real views.
    Screen { slug: "warn-failed-send", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(warn_failed_send) },
    Screen { slug: "warn-stopped-turn", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "warn-early-version", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "warn-bot-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_none) },
    Screen { slug: "bot-move-failed-notifications", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_notifications) },
    Screen { slug: "bot-move-done-notifications", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_move_notifications) },
    Screen { slug: "agents-conversation-down", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_agents_down) },
    Screen { slug: "insights-default", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-expanded", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-providers", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-narrowed", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-refreshing", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-empty", width: 1280., height: 960., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: None },
    // Before the box's first figures: the title and one quiet line.
    Screen { slug: "insights-loading", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-computers-updating", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-computer-away", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-asleep", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-asleep-late", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-asleep-never", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-computers-away", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-computers-away-narrow", width: 720., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-narrow", width: 720., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-expanded-narrow", width: 720., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-narrowed-narrow", width: 720., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-large-narrow", width: 720., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-large-narrowest", width: 720., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-large-middle", width: 960., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-large", width: 1280., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "insights-large-wide", width: 1680., height: 960., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-grid", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-list", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-bot", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-images", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-menu", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-empty", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-deleted", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-deleted-list", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "library-deleted-menu", width: 1240., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The Marketplace's page: its halves, and each of its own states.
    Screen { slug: "market-yours", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-browse", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-empty", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-late", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-search-hits", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-search-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-older", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-yours-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-browse-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // What the field's text led to, under it.
    Screen { slug: "market-look-skill", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-added", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-have", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-clash", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-list", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-chosen", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-read", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-site", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-npx", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-zip", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-folder", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-service", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-known", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-command", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-nothing", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-looking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-wait", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-wait-row", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-wait-row-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-collections", width: 1280., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-collections-narrow", width: 820., height: 1900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-up-hover", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-up-pressed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-offer", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-added", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-checking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-checked", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-update", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-update", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-deleted", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-remove", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-removed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-restored", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-offer", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-public", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-key", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-waiting", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-connected", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-needs", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-command", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-on", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-chosen", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-added", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-partly", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-loading", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-none", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-service-key", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-command-added", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-new-skill", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-change", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-change-theirs", width: 1280., height: 1000., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-change-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-skill-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-update-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-key-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-app-waiting-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-import-chosen-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-deleted-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-turning", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-off-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-turning-on", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-off-ended", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-list", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-row-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-turning", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-two-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-two-off-menu", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-all-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-needs", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-older", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-failed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-public", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-command-off", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-list", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-one-off-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-row-menu-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-off-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-failed-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-page-turn-list-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-skill-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-look-list-narrow", width: 820., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // #5737: Integrations as its list stands with the main computer: confirmed, being checked, the
    // main not answering; and an integration's sheet while it's checked.
    Screen { slug: "market-5737-confirmed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5737-checking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5737-unanswered", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5737-sheet-checking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-1-add", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-2-computers", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-3-signing", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-4-app", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-5-sheet", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-6-remove", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-7-list", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-8-back", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-9-one", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-10-token", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-one", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-many", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-sheet", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-walk", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-finished", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-finished-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-token", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-token-away", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-token-checking", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-token-refused", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-token-saving", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-token-done", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-alone", width: 1280., height: 1300., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-eight", width: 1280., height: 1300., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-5571-older", width: 1280., height: 1300., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-fleet-11-rename", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-connect", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-connect-oauth", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-skill-only-here", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-skill-own-version", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // Integrations (#5311): only those added, a link and a command being added; and as an older box draws it.
    Screen { slug: "market-add-link", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "market-add-command", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // #5375: a command whose suggested name is taken on this computer: where it runs, and why not, quietly.
    Screen { slug: "market-add-taken", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "settings-a-usage", width: 1280., height: 1400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "usage-many", width: 1140., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "usage-one", width: 920., height: 600., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "usage-empty", width: 920., height: 600., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "usage-failed", width: 920., height: 600., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "usage-stale", width: 920., height: 600., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "settings-a-models", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(models) },
    Screen { slug: "settings-a-permissions", width: 1280., height: 1640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(permissions) },
    Screen { slug: "settings-a-browser", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(browser) },
    // Settings › This Mac (`kuvo/settings/computer`): how Kuvo stands here; what needs you; a
    // confirmation in the box's words; what macOS allows Kuvo Helper.
    Screen { slug: "settings-this-mac", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    Screen { slug: "settings-this-mac-allowed", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    Screen { slug: "settings-this-mac-attention", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    Screen { slug: "settings-this-mac-narrow", width: 760., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    // #5772: a Mac with no Kuvo window, seen from another computer: Open System Settings opens on its screen.
    Screen { slug: "settings5772-elsewhere", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    Screen { slug: "settings5772-elsewhere-opened", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac_open_files) },
    Screen { slug: "settings5772-elsewhere-nobody", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    Screen { slug: "settings5772-elsewhere-opened-then-nobody", width: 1280., height: 1100., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(this_mac) },
    Screen { slug: "settings-a-later", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(elsewhere) },
    Screen { slug: "settings-a-machine", width: 1280., height: 1640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(machine) },
    Screen { slug: "settings-a-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(away) },
    Screen { slug: "settings-a-older", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(older) },
    Screen { slug: "settings-a-unreached", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(machine) },
    Screen { slug: "settings-a-search-yours", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(search_yours) },
    Screen { slug: "settings-a-search-computer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(search_computer) },
    Screen { slug: "settings-a-search-apart", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(search_apart) },
    Screen { slug: "settings-a-stale", width: 1280., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(stale) },
    Screen { slug: "settings-a-kinds", width: 1280., height: 1500., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(kinds) },
    Screen { slug: "settings-a-first-run", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(usage) },
    Screen { slug: "settings-a-narrow", width: 760., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(browser) },
    Screen { slug: "sign-in-choose", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_choose) },
    Screen { slug: "sign-in-key", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_key) },
    Screen { slug: "sign-in-form", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_form) },
    Screen { slug: "sign-in-browser", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_browser) },
    Screen { slug: "sign-in-device", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_device) },
    Screen { slug: "sign-in-code", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_code) },
    Screen { slug: "sign-in-by-itself", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_by_itself) },
    Screen { slug: "sign-in-paste", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_paste) },
    Screen { slug: "sign-in-elsewhere-waits", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_by_itself) },
    Screen { slug: "sign-in-elsewhere-busy", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_by_itself) },
    Screen { slug: "sign-in-elsewhere-code", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_printed_code) },
    Screen { slug: "sign-in-done", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_done) },
    Screen { slug: "sign-in-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(sign_in_failed) },
    Screen { slug: "feedback", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(feedback) },
    Screen { slug: "feedback-unread", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(feedback_unread) },
    Screen { slug: "feedback-no-version", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(feedback) },
    // The session menu (Draft B: row hover buttons, right-click & title-bar menus, popovers,
    // pinned ordering, archived filter, and held sessions).
    Screen { slug: "session-menu-row-hover", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_row_hover) },
    Screen { slug: "session-menu-row-menu", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "session-menu-title-menu", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_title_menu) },
    Screen { slug: "session-menu-rename", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_rename) },
    Screen { slug: "session-menu-delete-worktree", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_delete_worktree) },
    Screen { slug: "session-menu-delete-changed", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_delete_worktree) },
    Screen { slug: "session-menu-pinned", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_pinned) },
    Screen { slug: "archived-none", width: 1280., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "archived-line", width: 1280., height: 1000., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "archived-list", width: 1280., height: 820., session: Some("ses_lost"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_opened) },
    Screen { slug: "archived-list-keys", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_by_keys) },
    Screen { slug: "archived-many", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_opened) },
    Screen { slug: "archived-row-pointer", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_pointed) },
    Screen { slug: "archived-away", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_away) },
    Screen { slug: "archived-undo", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_undo) },
    Screen { slug: "archived-last-gone", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_last_gone) },
    Screen { slug: "archived-narrow", width: 760., height: 640., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(archived_narrow) },
    Screen { slug: "session-menu-archived", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(session_menu_archived) },
    Screen { slug: "session-menu-held", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The conversation header, its activity popover, and the composer’s message queue.
    Screen { slug: "conversation-activity-popover", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "conversation-activity-pictures", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    // A long command its agent waits on in the foreground, listed under Processes while it runs.
    Screen { slug: "activity-foreground-command", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "conversation-activity-empty", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    // Activity with the conversation's context (#963): open, and quiet.
    Screen { slug: "activity-context-unpinned", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    // Small fixes B: Add Project at Projects (the heading hovered), the search without its filter
    // button, and the pinned Activity card's Summary, Full and after Unpin.
    // The six fixes of 11-27: Create Project's sheet, a Work Queue step's chip, sessions at work
    // without a time, Settings as it was left, another computer's bot opened again, and Use a
    // reset asked in place in its card.
    Screen { slug: "ui1127-create-project", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ui1127_create_project) },
    Screen { slug: "ui1127-create-project-empty", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ui1127_create_project_empty) },
    Screen { slug: "ui1127-create-project-browse", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ui1127_create_project_empty) },
    Screen { slug: "ui1127-chip-row", width: 1080., height: 760., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "ui1127-sidebar-times", width: 1080., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "ui1127-settings-back", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ui1127_settings_back) },
    Screen { slug: "ui1127-bot-elsewhere", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ui1127_bot_elsewhere) },
    // #5076, #5075: an agent's two accounts as one ring with its card open; pictures shown at their
    // own shape (one, three in a row, a tall one) and yours on your messages.
    Screen { slug: "ui1127b-rings-two-accounts", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ring_card) },
    Screen { slug: "ui1127b-pictures-one-and-three", width: 1280., height: 1080., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "ui1127b-pictures-tall", width: 1280., height: 1080., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "ui1127b-pictures-yours", width: 1280., height: 1500., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "ui1127-use-reset", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(ui1127_use_reset) },
    Screen { slug: "small-1123-b-1-add-project", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "small-1123-b-2-search", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The activity card over a busy conversation: every section on, a few on, and Customize open.
    Screen { slug: "activity1127-all", width: 1280., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity1127-few", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity1127-customize", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_customizing) },
    // #5505: Outputs says how many there are in all (not the page's 200), and its last picture how many more.
    Screen { slug: "outputs5505-totals", width: 1280., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    // Activity as its own column right of the chat (#5120, D1's quiet list): a busy conversation
    // and a quiet one, with the side panel closed and then open beside it.
    Screen { slug: "activity1130-busy", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity1130-busy-panel", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_and_panel) },
    // #5380: the busy card with pictures past a row's width, two computers that didn't give their
    // outputs, three wake-ups and eight watches, and a session row pointed at (its stop).
    Screen { slug: "activity1130-busy-5380", width: 1440., height: 1400., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_5380) },
    Screen { slug: "activity1130-quiet", width: 1440., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity1130-quiet-panel", width: 1440., height: 900., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_and_panel) },
    // The card in each case it was drafted for (`stand_in::activity_cases`), then its lists, Customize,
    // the rows under the pointer, and the summarize point being dragged.
    Screen { slug: "activity-case-busy", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-one-command", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-case-new", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-case-at-rest", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-waiting", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-failed", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-three", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-forty", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-long-titles", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-two-pictures", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-case-thirty-pictures", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-case-away", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-case-near-limit", width: 1440., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-case-wakes-late", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_case_wakes_late) },
    Screen { slug: "activity-case-narrow", width: 720., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-list-sessions", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_sessions) },
    Screen { slug: "activity-older-card", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-older-list", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_sessions) },
    Screen { slug: "activity-morning", width: 1440., height: 760., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_sessions) },
    Screen { slug: "activity-morning-many", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_sessions) },
    Screen { slug: "activity-morning-narrow", width: 720., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_sessions) },
    Screen { slug: "activity-older-loading", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_older_end) },
    Screen { slug: "activity-older-failed", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_older_end) },
    Screen { slug: "activity-older-behind", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_older_end) },
    Screen { slug: "activity-older-search", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_older_search) },
    Screen { slug: "activity-older-none", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_older_search) },
    Screen { slug: "subagents-older-rest", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subagents_older) },
    Screen { slug: "subagents-older-loading", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subagents_older_end) },
    Screen { slug: "subagents-older-failed", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subagents_older_end) },
    Screen { slug: "subagents-older-behind", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(subagents_older_end) },
    Screen { slug: "activity-list-commands", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_commands) },
    Screen { slug: "activity-list-wake-ups", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_wake_ups) },
    Screen { slug: "paused-checks", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-ask", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-long", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-several", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-line", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-ask-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "paused-checks-long-narrow", width: 620., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(paused_checks) },
    Screen { slug: "activity-list-when-back", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_when_back) },
    Screen { slug: "activity-list-files", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_files) },
    Screen { slug: "activity-list-pictures", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_pictures) },
    Screen { slug: "activity-list-side-chats", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_side_chats) },
    Screen { slug: "activity-list-customize", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_list_customize) },
    Screen { slug: "activity-point-session", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_point_session) },
    Screen { slug: "activity-point-line", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_point_line) },
    Screen { slug: "activity-point-context", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_point_context) },
    Screen { slug: "activity-point-drag", width: 1440., height: 900., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_point_drag) },
    // The card with over two hundred of everything (`stand_in::activity_many`, #5314), at the app's
    // first size and its smallest; a bot's with as many finished.
    Screen { slug: "activity-many", width: 1240., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-many-narrow", width: 720., height: 480., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-many-bot", width: 1240., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    Screen { slug: "activity-many-bot-narrow", width: 720., height: 480., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    // All of its sessions at work, from Sessions' "Show all 216" (#5314).
    Screen { slug: "activity-many-all", width: 1240., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_all_sessions) },
    Screen { slug: "activity-many-processes-narrow", width: 720., height: 480., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_all_processes) },
    Screen { slug: "activity-context-quiet", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    // Activity with an inherited number above the model limit, editing, near its own number,
    // and before the model's size is known.
    Screen { slug: "activity-summarize-early", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-summarize-picking", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity_picking) },
    Screen { slug: "activity-summarize-near", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "activity-summarize-unmeasured", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "conversation-header-running", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "floating-composer-end", width: 1280., height: 820., session: Some("ses_lighthouse"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The same in a long group chat and a long side chat: the last message clear of the composer at
    // the end.
    Screen { slug: "floating-composer-group-end", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(group_chat_live) },
    Screen { slug: "floating-composer-side-end", width: 1340., height: 840., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(side_chat_long) },
    Screen { slug: "floating-composer-scrolled", width: 1280., height: 820., session: Some("ses_lighthouse"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "floating-composer-grown", width: 1280., height: 820., session: Some("ses_lighthouse"), typed: Some("Here are the two screens: the header still wraps on the narrow one, and the footer’s links run into each other."), empty: false, opens: &[], walks: 0, attach: &["shots/theme-dark.png", "kuvo_ui/src/theme.rs"], panel: None },
    Screen { slug: "composer-queue-two", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "composer-queue-dragging", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "composer-queue-long", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bars-one", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bars-many", width: 1280., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "bars-folded", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "bars-output", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(activity_output) },
    Screen { slug: "bars-bot", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat) },
    Screen { slug: "bars-narrow", width: 760., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The mode menu and Full Access the first time; a new session's Local or Worktree.
    Screen { slug: "mode-menu", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(mode_menu) },
    Screen { slug: "mode-full-access", width: 1280., height: 820., session: Some("ses_recipes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(full_access_question) },
    Screen { slug: "landing-worktree", width: 1280., height: 820., session: None, typed: Some("Make the footer links work on mobile"), empty: false, opens: &[], walks: 0, attach: &[], panel: Some(landing_worktree) },
    Screen { slug: "landing-worktree-menu", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(landing_worktree) },
    // Chief, the setup's main bot: nothing answers him yet (the way to an agent in the composer's
    // place); only a free model that learns from what's sent; one on its way, what was sent waiting
    // for it; still being made, in a window that was nowhere yet; and pinned on top of Bots.
    Screen { slug: "chief-needs-agent", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(chief_open) },
    Screen { slug: "chief-free-learns", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(chief_open) },
    Screen { slug: "chief-waits", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(chief_waits) },
    Screen { slug: "chief-coming", width: 1280., height: 820., session: None, typed: None, empty: true, opens: &[], walks: 0, attach: &[], panel: Some(chief_coming) },
    // Its Job: the role Kuvo gives it, and under it what the person added (none yet; some; being written).
    Screen { slug: "chief-job", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chief_job) },
    Screen { slug: "chief-job-added", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chief_job) },
    Screen { slug: "chief-job-edit", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chief_job_edit) },
    Screen { slug: "chief-bots-list", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(chief_open) },
    // Bot sidebar status marks (at a row's end, and at the corner of a face) and the Outputs popover media strip.
    Screen { slug: "calm-sessions", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "calm-sessions-many", width: 1280., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "calm-bots", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "calm-bots-compact", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "calm-reply", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // What's pinned on top of the bots, in every state.
    Screen { slug: "whats-new-big", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-whole", width: 1280., height: 1420., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-smallest", width: 720., height: 480., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-strip", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-several", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-behind", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-fixes", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-nothing", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::open) },
    Screen { slug: "whats-new-note", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::note) },
    Screen { slug: "whats-new-note-several", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::note) },
    Screen { slug: "whats-new-note-hidden", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::note_hidden) },
    Screen { slug: "whats-new-note-strip", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::note) },
    Screen { slug: "whats-new-note-smallest", width: 720., height: 480., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(whats_new::note) },
    Screen { slug: "column", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-tall", width: 1280., height: 1200., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-nine", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::open) },
    Screen { slug: "column-bot", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::bot) },
    Screen { slug: "column-first-day", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-narrow", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-hidden", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::hidden) },
    // In full screen, where macOS hides the window's buttons.
    Screen { slug: "column-full-screen", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::full_screen) },
    Screen { slug: "column-full-screen-narrow", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::full_screen) },
    Screen { slug: "column-full-screen-hidden", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::full_screen_hidden) },
    // Group chats of bots and of sessions: their rows, the title bar's faces, the members and who said what.
    Screen { slug: "column-group-sessions", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::group) },
    Screen { slug: "column-group-bots", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::group) },
    Screen { slug: "column-group-mixed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::group) },
    Screen { slug: "column-group-no-logo", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::group) },
    Screen { slug: "column-group-members", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::group) },
    title_screen("column-title-long-wide", 1280.),
    title_screen("column-title-long-narrow", 860.),
    title_screen("column-title-long-smallest", 720.),
    title_screen("column-title-long-smallest-larger", 720.),
    title_screen("column-title-short-wide", 1280.),
    title_screen("column-title-short-narrow", 860.),
    title_screen("column-title-short-smallest", 720.),
    title_screen("column-title-session-wide", 1280.),
    title_screen("column-title-session-narrow", 860.),
    title_screen("column-title-session-smallest", 720.),
    title_screen("column-title-alone-wide", 1280.),
    title_screen("column-title-alone-narrow", 860.),
    title_screen("column-title-alone-smallest", 720.),
    title_screen("column-title-windows-wide", 1280.),
    title_screen("column-title-windows-narrow", 860.),
    title_screen("column-title-windows-smallest", 720.),
    Screen { slug: "column-smallest", width: 720., height: 480., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-more", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-help", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-new", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-search-pointer", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::read) },
    Screen { slug: "column-settings", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::settings) },
    Screen { slug: "column-queue", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::queue) },
    Screen { slug: "column-queue-smallest", width: 720., height: 480., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::queue) },
    Screen { slug: "column-library", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::library) },
    Screen { slug: "column-by-bots", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::by_bots) },
    Screen { slug: "column-archived", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::archived) },
    Screen { slug: "column-undo", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(column::archive_one) },
    Screen { slug: "pins-one", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-two", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-nine", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-three", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-five", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-selected", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-smallest", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-widest", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-names", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-names-row", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-pointer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-row-menu", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-face-menu", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-dragging", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-same-name", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-coming", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-unheard", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-waiting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-bots-failed", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-one-computer", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-narrow", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    // One alone on top, in the middle: at each width, with a long name, with group chats below, another dragged beside it.
    Screen { slug: "pins-alone", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-smallest", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-wide", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-strip", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-long-name", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-group-chats", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-dragging", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    Screen { slug: "pins-alone-then-two", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(pins::open) },
    // The + over the list, pressed.
    Screen { slug: "bots-add-menu", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "bots-sidebar-states", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    // Bots whose sessions work while they rest, and one whose session needs you: wide, and folded to faces.
    Screen { slug: "bots-resting-sessions-work", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat) },
    Screen { slug: "bots-resting-sessions-work-compact", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat) },
    Screen { slug: "bots-sessions-unreachable", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    // A bot on studio-mini, off for three hours: when it was last seen.
    Screen { slug: "bots-computer-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    // A bot on another computer: its conversation while that computer is off (its last transcript
    // with one quiet line, the composer still there), and once it answers again.
    Screen { slug: "bot-chat-computer-away", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remote_bot_chat) },
    // The same while devbox only switches to a new Kuvo: updating, and about when it's back.
    Screen { slug: "bot-chat-computer-updating", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remote_bot_chat) },
    Screen { slug: "bot-chat-computer-back", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(remote_bot_chat) },
    Screen { slug: "bots-compact-states", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bots) },
    Screen { slug: "outputs-popover-media", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "outputs-popover-images", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity_images) },
    Screen { slug: "outputs-copy-went", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(output_copy_went) },
    Screen { slug: "outputs-copy-went-picture", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(output_copy_went_picture) },
    Screen { slug: "outputs-popover-bot", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    // A long schedule in the same popover: a few of each, then Show All (it scrolls as one).
    Screen { slug: "outputs-popover-bot-long", width: 1280., height: 860., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_activity) },
    // The Outputs popover (#932): every section, loading, and the side chats.
    Screen { slug: "outputs-popover-full", width: 1280., height: 900., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity) },
    Screen { slug: "outputs-popover-loading", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(conversation_activity_loading) },
    Screen { slug: "stage-viewer-single", width: 1280., height: 820., session: Some("ses_dark"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(open_single_picture) },
    // The website's pictures (kuvo.run's landing page): one demo world (`stand_in::landing`), every
    // picture at one size. Hero: a bot splitting a job across three computers. Bots: a group
    // chat's night. Computers: Computers, each at work. Plans: a session waiting out its plan's limit.
    Screen { slug: "site-hero", width: 1120., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(site_chief) },
    Screen { slug: "site-bots", width: 1120., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(site_group) },
    Screen { slug: "site-computers", width: 1120., height: 700., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(site_computers) },
    Screen { slug: "site-plans", width: 1120., height: 700., session: Some("ses_notes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // The same on a phone: each scene in a narrow window, so its words wrap rather than shrink.
    // (Computers' is a closer crop of the picture above.)
    Screen { slug: "site-hero-phone", width: 400., height: 640., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(site_chief_phone) },
    Screen { slug: "site-bots-phone", width: 400., height: 940., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(site_group) },
    Screen { slug: "site-plans-phone", width: 540., height: 760., session: Some("ses_notes"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    // An agent's own to-do tool is an ordinary step (#5750): a conversation at work with the
    // sidebar beside it, and a bot at work with its row in Bots; no card, count or line.
    Screen { slug: "todo5750-conversation", width: 1280., height: 820., session: Some("ses_signup"), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None },
    Screen { slug: "todo5750-bot", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(bot_chat) },
    // Caps Kuvo holds turns at (#5768): typed in Settings › Usage, a bot's own on its Activity card
    // (its own, following Settings, a stricter one over it, read off the main computer), and its conversation waiting at
    // one with three messages, a reset known or not.
    Screen { slug: "caps-settings", width: 1280., height: 2400., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(plan_caps::settings) },
    Screen { slug: "caps-card", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(plan_caps::card) },
    Screen { slug: "caps-waiting", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(plan_caps::waiting) },
    Screen { slug: "caps-waiting-unknown", width: 1280., height: 820., session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(plan_caps::waiting) },
];

fn chief_job(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_chief", window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| page.show_tab("job", cx));
}

fn chief_job_edit(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    chief_job(workspace, window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| page.edit_job(cx));
}

/// Chief's conversation among the bots, its Activity open: three sessions at work.
fn site_chief(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_chief", "ses_chief", None, window, cx);
    open_activity(workspace, cx);
}
/// Chief's conversation, the sidebar folded.
fn site_chief_phone(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_chief", "ses_chief", None, window, cx);
    workspace.toggle_sidebar(window, cx);
}
/// A conversation with what was answered in it: a question (`answer`, `changing`), the lines other
/// asks leave (`lines`), or what was said on the steps that asked (`steps`).
fn landed(stand_in: &StandIn, slug: &str) {
    use serde_json::json;
    const ASKED: &str = "Where should the rate limits live?";
    let step = |id: &str, at: f64, content: serde_json::Value, asked: serde_json::Value| json!({ "type": "assistant", "id": id, "time": { "created": NOW - at, "completed": NOW - at + 500. }, "agent": "build", "finish": "stop",
        "content": content, "metadata": { "kuvo": { "asked": asked } } });
    let says = |words: &str| json!([{ "type": "text", "text": words }]);
    let answer = |id: &str, at: f64, title: String, words: &str, change: bool| {
        let mut yours = json!({ "title": title, "words": words });
        if change {
            yours["change"] = json!({ "id": id, "session": "ses_dark", "title": ASKED, "posted": true,
                "questions": [{ "key": "q0", "title": null, "question": ASKED, "multiple": false, "custom": true, "required": true, "picked": words,
                    "options": [{ "value": "In Redis", "label": "In Redis", "description": "Shared by every server" }, { "value": "In memory", "label": "In memory", "description": "One count for each server" }] }],
                "shown": { "title": ASKED, "line": format!("You answered: {words}"), "about": "question", "waits": false, "no": "Cancel", "yes": "Change" } });
        }
        json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": words, "metadata": { "kuvo": { "note": "askAnswer", "yourAnswer": yours } } })
    };
    let record = |id: &str, kind: &str, title: &str, words: &str, open: Option<&str>| {
        let mut card = json!({ "id": id, "kind": kind, "title": title, "changes": [], "words": words });
        if let Some(open) = open { card["open"] = json!(open); }
        stand_in.add_message("ses_dark", json!({ "type": "user", "id": format!("msg_{id}"), "time": { "created": NOW - 5_000. }, "text": words, "metadata": { "kuvo": { "proposal": card } } }));
    };
    if matches!(slug, "asking-save-saved" | "asking-save-declined") {
        record("key", "vault", "STAGING_API_KEY", if slug == "asking-save-saved" { "You saved it in your Vault." } else { "Not saved." }, None);
        return;
    }
    if slug.starts_with("landed-long") {
        const LONG: &str = "Should a request over the limit wait its turn or be refused at once? Waiting keeps older apps working, and refusing at once says plainly what happened and lets the caller decide when to try again.";
        stand_in.add_message("ses_dark", step("m1", 60_000., says("One thing first: where the limits are counted decides the rest."), json!([{ "line": format!("Asked: {LONG}"), "answer": "msg_ask_a" }])));
        stand_in.add_message("ses_dark", step("m2", 50_000., json!([{ "type": "tool", "id": "t1", "name": "kuvo-browser_answer_ask", "title": "Answered a session", "doing": "Answering a session",
            "answeredSession": { "session": "ses_copy", "title": "Pricing page copy", "computer": { "id": "here", "name": "Studio" },
                "answer": { "line": "Price: Yearly first; Trial: Two weeks", "words": "**Which price comes first?**\n\nYearly first\n\n**How long is the trial?**\n\nTwo weeks" } },
            "state": { "status": "completed", "input": { "session": "ses_copy", "answer": "{\"1\": \"Yearly first\", \"2\": \"Two weeks\"}", "reason": "The brief says so." }, "content": [{ "type": "text", "text": "Answered." }] } }]), json!([])));
        stand_in.add_message("ses_dark", step("m3", 45_000., says("Meanwhile I moved the counter out of the request handler."), json!([])));
        stand_in.add_message("ses_dark", answer("msg_ask_a", 40_000., LONG.into(), "Refuse it at once", false));
        return;
    }
    let asked = json!([{ "line": format!("Asked: {ASKED}"), "answer": "msg_ask_a" }]);
    stand_in.add_message("ses_dark", step("m1", 60_000., says("One thing first: where the limits are counted decides the rest."), asked));
    if slug.starts_with("landed-lines") {
        record("project", "project", "Project harbor-notes", "Made at ~/Projects/harbor-notes on This Mac.", Some("project:/Users/sam/Projects/harbor-notes"));
        record("reset", "reset", "Limit reset for Codex", "Used one. 2 are left.", None);
        record("key", "vault", "Search API key", "You added it to your Vault.", None);
        record("skipped", "question", "Which name should the button have?", "Skipped", None);
        return;
    }
    if slug == "landed-steps" {
        let ran = |id: &str, command: &str, said: &str| json!({ "type": "tool", "id": id, "name": "bash", "youAnswered": said, "state": { "status": "completed", "input": { "command": command }, "content": [{ "type": "text", "text": "ok" }] } });
        let mut refused = ran("t2", "rm -rf build", "You didn’t allow it");
        refused["notDone"] = json!("Didn’t run");
        refused["state"]["content"] = json!([]);
        stand_in.add_message("ses_dark", step("m2", 50_000., json!([ran("t1", "redis-cli flushdb", "You allowed it once"), refused]), json!([])));
        return;
    }
    stand_in.add_message("ses_dark", step("m2", 50_000., says("Meanwhile I moved the counter out of the request handler."), json!([])));
    stand_in.add_message("ses_dark", answer("msg_ask_a", 40_000., ASKED.into(), "In Redis", slug == "landed-changing"));
    if slug != "landed-changing" {
        stand_in.add_message("ses_dark", step("m3", 30_000., says("Redis it is. The counters now live there."), json!([])));
        stand_in.add_message("ses_dark", answer("msg_ask_b", 20_000., format!("Changed: {ASKED}"), "In memory", true));
    }
}

/// The "Release 2.4" group chat, the sidebar folded.
fn site_group(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "group_chat:group_chat_search:keyA", window, cx);
    workspace.toggle_sidebar(window, cx);
}
/// Computers, build-server's page.
fn site_computers(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "computer:key_build_server", window, cx);
}

/// An area's row, picked: what its page shows.
fn pick(workspace: &mut Workspace, area: Area, key: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(area, window, cx);
    if let Some(view) = workspace.area_view(area).cloned() {
        view.update(cx, |view, cx| view.select(Some(key.to_owned()), cx));
    }
}

/// Bots with the sidebar folded: the group and the divider stay together, then the title.
fn bots_folded(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_mira", window, cx);
    workspace.toggle_sidebar(window, cx);
}

/// A session with the sidebar folded.
fn sidebar_folded(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_sidebar(window, cx);
}

/// Docs's page, Delete Bot asked and confirmed.
fn bot_deleted(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_docs", window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| {
        page.act(BotAct::Delete, cx);
        page.save_editor(cx);
    });
}

/// #231's sub-items folded under it.
fn queue_sub_items_folded(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::FoldSubItems("wqi_231".into()), cx));
}

/// #234's page: its sub-item once under Sub-items, and Related with a long title, in a narrow window.
fn queue_item_related(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, "item:wqi_234", window, cx);
}

/// Remove Project's confirm for Website.
fn remove_project_confirm(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.ask_remove_project(&format!("{}/Projects/website", kuvo::stand_in::HOME), window, cx);
}

/// Remove Project's confirm for Website, its folder to go to the Trash too.
fn remove_project_delete_folder(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_project_confirm(workspace, window, cx);
    workspace.pick_delete_folder(true, cx);
}

/// A project kept in a long temporary folder, as an agent's run can leave one.
const LONG_FOLDER: &str = "/private/var/folders/x7/k2m9q4h81n_5d0rlw3c6tj8g0000gn/T/run.kuvo.code/agents/mc4-work";

/// Remove Project's confirm for a project in [`LONG_FOLDER`].
fn remove_project_long_path(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.ask_remove_project(LONG_FOLDER, window, cx);
}

/// The message sent whose delivery its box couldn't confirm, shown whole (#5347).
fn open_unconfirmed_send(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.toggle(kuvo::entries::Fold::Card("msg_unsure_a".into(), 0), cx));
    }
}

/// Remove Project's confirm for devbox's Billing, asked from this computer.
fn remove_project_elsewhere(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.ask_remove_project("key_devbox:/home/sam/billing", window, cx);
}


/// Chats folded under their header.
fn chats_folded(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_project(kuvo::sidebar::CHATS, cx);
}

fn bots(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_mira", window, cx);
}

fn bot_move_place(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
}

fn bot_move_menu(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots(workspace, window, cx);
    kuvo::moves::MovesView::open_settings_menu(workspace.moves(), MoveTarget::new(MoveKind::Bot, "bot_mira"), workspace.box_name().to_string(), window, cx);
}

/// Mira's sessions as the screen `slug` has them.
fn mira_sessions(slug: &str) -> serde_json::Value {
    let command = "A command is running.";
    let stays = |title: &str, why: &str| serde_json::json!({ "id": format!("ses_{title}"), "title": title, "why": why });
    let said = |count: usize, staying: Vec<serde_json::Value>, staying_count: usize| serde_json::json!({ "count": count, "stayingCount": staying_count, "revision": slug, "staying": staying });
    match slug.trim_start_matches("bot-move-sessions-") {
        "one" => said(1, vec![], 0),
        "staying" | "done" => said(3, vec![stays("Reconcile the invoices export", command)], 1),
        "many" => said(48, vec![stays("Reconcile the invoices export", command), stays("Move posts 15 to 22 to the new editor", "It waits for your answer."), stays("Shorter words on the class page", command), stays("Check the site on a phone and a wide window", command), stays("Which hero photo for the winter sale?", "It waits for your answer.")], 11),
        "all-stay" => said(2, vec![stays("Reconcile the invoices export", command), stays("Which hero photo for the winter sale?", "It waits for your answer.")], 2),
        "settings" => {
            let mut said = said(3, vec![], 0);
            said["settings"] = serde_json::json!([{ "id": "ses_a", "title": "Website", "files": [".env", ".env.local"] }, { "id": "ses_b", "title": "Billing", "files": ["api/.env"] }]);
            said
        }
        _ => said(3, vec![], 0),
    }
}

fn bot_move_sessions(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_move_confirm(workspace, window, cx);
}

fn bot_move_sessions_done(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_move_confirm(workspace, window, cx);
    workspace.moves().clone().update(cx, |view, cx| {
        view.tick_sessions(false, cx);
        view.submit(window, cx);
    });
    bell_listing(workspace, cx, vec![]);
    workspace.toggle_notifications(cx);
}

/// What's ticked and pressed once its confirm is open.
fn bot_move_sessions_states(workspace: &mut Workspace, stand_in: &StandIn, slug: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = workspace.moves().clone();
    view.update(cx, |view, cx| match slug.trim_start_matches("bot-move-sessions-") {
        "off" | "all-stay" => {}
        "settings" => view.tick_sessions(true, cx),
        "sending" => {
            view.tick_sessions(false, cx);
            view.show_sending(cx);
        }
        "changed" | "none-left" => {
            view.tick_sessions(false, cx);
            stand_in.set_move_sessions(if slug.ends_with("changed") { mira_sessions("bot-move-sessions-staying") } else { serde_json::Value::Null });
            view.submit(window, cx);
        }
        _ => view.tick_sessions(false, cx),
    });
}

fn bot_move_confirm(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots(workspace, window, cx);
    let target = MoveTarget::new(MoveKind::Bot, "bot_mira");
    let place = workspace.client().move_places(&target).expect("move places").places.remove(0);
    workspace.moves().update(cx, |view, cx| view.ask(target, place, None, window, cx));
}

/// A move's result, then the title bar's notifications open, where it's said (#339).
fn bot_move_notifications(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_move_result(workspace, window, cx);
    workspace.toggle_notifications(cx);
}

/// One of yours that couldn't go (the stand-in refuses sends), with its notice under it.
fn warn_failed_send(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    let composer = workspace.conversation().expect("the conversation").read(cx).composer().clone();
    let field = composer.read(cx).field().clone();
    field.update(cx, |field, cx| field.set_text("Also cap the backoff at 30 seconds and log the attempt count.", cx));
    composer.update(cx, |composer, cx| composer.send(cx));
}

fn bot_move_result(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_move_confirm(workspace, window, cx);
    workspace.moves().update(cx, |view, cx| view.submit(window, cx));
}

/// Bots' page view.
/// What a screen has pressed on it before it's taken, by the names `shot_points` keeps.
fn presses(slug: &str) -> &'static [&'static str] {
    match slug {
        "bots-add-menu" | "column-new" => &["new-menu"],
        "contrast-menu-highlighted" => &["new-menu", "key:down"],
        "column-search-pointer" => &["over:open-search"],
        "column-more" => &["column-more"],
        "panel-browser-wide-zoom" => &["browser-zoom"],
        "panel-filled-asking" | "panel-filled-narrow" => &["panel-fill"],
        "panel-tab-menu" => &["right:panel-tab-showing"],
        "market-page-skill-up-pressed" => &["window-up"],
        "queue-filter-menu" => &["queue-filter"],
        "suggest-settings-places" => &["row-suggestion-model-menu"],
        "column-help" | "help-menu" => &["column-more", "key:up", "key:enter"],
        _ => &[],
    }
}

/// Ready-made bots for New Bot, as a catalog has them.
fn new_bot_suggestions() -> Vec<serde_json::Value> {
    [
        ("garden-log", "Morning Brief", "What needs you today, at 9", "amber", "round"),
        ("bug-watch", "Bug Watch", "Checks new bug reports", "coral", "gem"),
        ("release-notes", "Release Notes", "Writes up each release in plain words for the people who use it", "violet", "bloom"),
        ("supplier-watch", "Supplier Watch", "Reads what suppliers send", "sky", "pebble"),
    ]
    .into_iter()
    .map(|(id, title, summary, color, shape)| {
        let mut bot = StandIn::catalog_bot();
        bot["id"] = id.into();
        bot["title"] = title.into();
        bot["summary"] = summary.into();
        bot["look"]["color"] = color.into();
        bot["look"]["shape"] = shape.into();
        bot
    })
    .collect()
}

fn bots_page(workspace: &Workspace, cx: &gpui::App) -> gpui::Entity<BotsView> {
    workspace.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots")
}

fn group_chat(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "group_chat:group_chat_grplaunch:keyA", window, cx);
}
fn group_chat_live(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "group_chat:group_chat_search:keyA", window, cx);
}
/// A bot with nothing under way and no sessions.
fn bot_quiet(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_release", window, cx);
}
fn bot_page_there(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "elsewhere:bot_docs", window, cx);
}
/// Its page asked for once all else is read (opened, or Try Again pressed), the answer never coming.
fn bot_page_there_held(again: bool, workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    let page = bots_page(workspace, cx);
    std::mem::forget(page.update(cx, |page, _| page.hold_page_read()));
    if again {
        page.update(cx, |page, cx| {
            page.try_again(cx);
            // (Its area reads the page once more with the list.)
            std::mem::forget(page.hold_page_read());
        });
    } else {
        let bots = workspace.area_view(Area::Bots).cloned().expect("Bots");
        bots.update(cx, |bots, cx| bots.select(Some("elsewhere:bot_docs".into()), cx));
    }
}
fn show_more_once(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let website = format!("{}/Projects/website", kuvo::stand_in::HOME);
    workspace.show_more(&website, cx);
}

/// The Activity column open right of the chat, from its header button.
fn open_activity(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    if workspace.activity().is_none() {
        workspace.toggle_activity(cx);
    }
}

/// The conversation's Activity column, open beside it.
fn conversation_activity(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    open_activity(workspace, cx);
}

/// The Activity column open, its first session's row pointed at.
fn activity_5380(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    open_activity(workspace, cx);
    if let Some(card) = workspace.activity().cloned() {
        card.update(cx, |card, cx| card.point_at("activity-session-ses_w0", cx));
    }
}

/// The Activity column open, and the side panel opened after it from its own button.
fn activity_and_panel(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    open_activity(workspace, cx);
    if !workspace.is_panel_open() {
        workspace.toggle_panel(cx);
    }
}

/// Its Activity column, with `then` done to it.
fn activity_with(workspace: &mut Workspace, cx: &mut Context<Workspace>, then: impl FnOnce(&mut kuvo::work_bars::ActivityCard, &mut Context<kuvo::work_bars::ActivityCard>)) {
    open_activity(workspace, cx);
    if let Some(card) = workspace.activity().cloned() {
        card.update(cx, then);
    }
}

/// Its card with Customize open in it.
fn activity_customizing(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.customize(cx));
}

fn conversation_activity_picking(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.edit_summary(window, cx));
}

fn conversation_activity_loading(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.hold_loading(cx));
}

fn conversation_activity_images(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.show_list(Section::Pictures, window, cx));
}

/// A deleted file opened from the Activity column after its last copy went.
fn output_copy_went(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.open_output(&serde_json::from_value(copy_went("pricing-notes.md")).expect("a file"), window, cx));
}

fn output_copy_went_picture(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.open_output(&serde_json::from_value(copy_went("pricing.png")).expect("a file"), window, cx));
}

fn copy_went(name: &str) -> serde_json::Value {
    let (kind, media) = if name.ends_with(".png") { ("image", "image/png") } else { ("document", "text/markdown") };
    serde_json::json!({
        "id": format!("art_{name}"), "path": format!("/Users/sam/Projects/website/{name}"), "name": name, "kind": kind, "type": media,
        "shelf": if kind == "image" { "images" } else { "docs" }, "gone": 1_760_000_000., "latest": { "n": 1, "reason": "cleared" },
    })
}

/// The Activity column open on all of its commands, its smallest.
fn activity_all_processes(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.show_list(Section::Processes, window, cx));
}

/// The Activity column open on all of its sessions at work.
fn activity_all_sessions(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    activity_with(workspace, cx, |card, cx| card.show_list(Section::Sessions, window, cx));
}

fn bot_activity(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_chat(workspace, window, cx);
    open_activity(workspace, cx);
}

/// A bot's card, with `then` done to it.
fn bot_activity_with(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>, then: impl FnOnce(&mut kuvo::work_bars::ActivityCard, &mut Window, &mut Context<kuvo::work_bars::ActivityCard>)) {
    bot_activity(workspace, window, cx);
    if let Some(card) = workspace.activity().cloned() {
        card.update(cx, |card, cx| then(card, window, cx));
    }
}

fn activity_case_wakes_late(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, _, cx| card.hold_wakes(cx));
}

fn activity_list_sessions(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| card.show_list(Section::Sessions, window, cx));
}

thread_local! {
    /// The screen being drawn, for what differs between those posed by one function.
    static SHOT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

/// The end of a bot's sessions read so far, of thousands: more being read, or not to be had.
fn activity_older_end(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| {
        card.show_list(Section::Sessions, window, cx);
        if SHOT.with(|shot| shot.get()).ends_with("loading") { card.hold_older(cx); }
        card.show_end("", cx);
    });
}

fn activity_older_search(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| {
        card.show_list(Section::Sessions, window, cx);
        card.show_end(if SHOT.with(|shot| shot.get()).ends_with("none") { "nothing like it" } else { "prices" }, cx);
    });
}

fn subagents_older(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_chat(workspace, window, cx);
    workspace.arrive(kuvo::panel::Arrival::Subagents(None), cx);
}

fn subagents_older_end(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    subagents_older(workspace, window, cx);
    let view = workspace.panel().read(cx).subagents();
    if let Some(view) = view {
        view.update(cx, |view, cx| view.show_end(SHOT.with(|shot| shot.get()).ends_with("loading"), cx));
    }
}

fn activity_list_commands(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| card.show_list(Section::Processes, window, cx));
}

fn activity_list_files(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| card.show_list(Section::Outputs, window, cx));
}

fn activity_list_pictures(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| card.show_list(Section::Pictures, window, cx));
}

fn activity_list_side_chats(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| card.show_list(Section::SideChats, window, cx));
}

/// Its wake-ups, one of them being cancelled and another pointed at.
fn activity_list_wake_ups(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| {
        card.show_list(Section::WakeUps, window, cx);
        card.ask_to_cancel(kuvo_box::wakes::Cancel::Wake("case1".into()), cx);
        card.point_at("watch-c1", cx);
    });
}

/// Checks that wait until you allow them: their list, one of them asked about, or their line.
fn paused_checks(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let slug = SHOT.with(|shot| shot.get()).trim_end_matches("-narrow");
    bot_activity_with(workspace, window, cx, |card, window, cx| {
        if slug.ends_with("line") { return; }
        card.show_list(Section::WakeUps, window, cx);
        if slug.ends_with("ask") || slug.ends_with("long") { card.ask_to_allow("build", cx); }
    });
}

/// The wake-ups of a bot whose checks wait: one, or several with one its permissions rule out.
fn paused_wakes(stand_in: &StandIn, slug: &str) {
    use serde_json::json;
    let slug = slug.trim_end_matches("-narrow");
    let check = if slug.ends_with("long") {
        "cd /Users/sam/Projects/shop && git fetch --quiet origin && for branch in $(git for-each-ref --format='%(refname:short)' refs/remotes/origin/release); do gh run list --branch \"${branch#origin/}\" --limit 1 --json conclusion,headBranch,url --jq '.[] | select(.conclusion == \"failure\") | \"\\(.headBranch): \\(.url)\"'; done && curl --silent --fail https://status.example.com/api/v2/components/0b7c1f3e5d9a48c2b6f0e4d8a1c3b5f7e9d2a4c6b8f0e1d3c5a7b9f1e3d5c7a9/summary.json"
    } else {
        "git fetch -q && gh run list -L1 --json conclusion"
    };
    let paused = |letters: &str, summary: &str, every: &str, often: &str, check: &str| json!({ "letters": letters, "every": every, "summary": summary, "check": check, "waits": {
        "words": "Paused until you allow it",
        "allow": { "question": format!("Let this check run {often}?"), "about": format!("{summary}. This bot asks before it runs commands."), "check": check },
    } });
    let mut watches = vec![
        paused("build", "Tell when the build breaks", "1h", "every hour", check),
        json!({ "letters": "reviews", "next": NOW / 1000. + 2400., "every": "2h", "summary": "New reviews on the listing" }),
    ];
    if slug.ends_with("several") {
        watches.push(paused("disk", "Watch free disk space on mini", "10m", "every 10 minutes", "df -h /"));
        watches.push(paused("mirror", "Tell when the mirror in Oslo falls behind the one in Berlin", "1h", "every hour", "curl -s https://oslo.example.com/lag"));
        watches.push(json!({ "letters": "keys", "every": "1d", "summary": "Watch the certificate of the shop", "waits": { "words": "Your permissions don’t let it run" } }));
    }
    stand_in.set_bot_wakes("bot_mira", vec![json!({ "id": "morning", "due": NOW / 1000. + 14. * 3600., "every": "1d", "summary": "Send the morning summary", "cancelKey": "morning" })], watches);
}

/// One that waits until you're back at a computer, after those with a time.
fn activity_list_when_back(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, window, cx| card.show_list(Section::WakeUps, window, cx));
}

fn activity_list_customize(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, _, cx| card.customize(cx));
}

fn activity_point_session(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, _, cx| card.point_at("activity-session-ses_case_0", cx));
}

fn activity_point_line(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, _, cx| card.point_at("activity-sessions", cx));
}

fn activity_point_context(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, _, cx| card.point_at("activity-context", cx));
}

fn activity_point_drag(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_activity_with(workspace, window, cx, |card, _, cx| card.drag_summary(400_000, cx));
}

fn activity_output(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    conversation_activity(workspace, window, cx);
    let activity = workspace.conversation().expect("conversation").read(cx).bars().clone();
    let command = activity.read(cx).background().commands.iter().find(|command| command.id == "sh_dev").cloned();
    if let Some(command) = command {
        workspace.arrive(kuvo::panel::Arrival::Process { session: "ses_signup".into(), command }, cx);
    }
}
/// Full Access picked the first time on this computer: asked in the composer.
fn full_access_question(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.read(cx).composer().clone().update(cx, |composer, cx| composer.pick_approval(kuvo_box::approval::Approval::FullAccess, cx));
    }
}
/// A new session in the website project, set to start in a worktree of its own.
fn landing_worktree(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.new_session(None, window, cx);
    workspace.pick_place(kuvo_box::models::StartIn::Project("/Users/sam/Projects/website".into()), cx);
    workspace.landing().clone().update(cx, |composer, cx| {
        composer.read_at_once(cx);
        composer.set_worktree(true, cx);
    });
}
fn remote_bot_chat(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_release", "ses_releases", None, window, cx);
}
/// #5269's composer, in a conversation or a bot's, in one of its states: empty (idle, its context
/// ring), typed, with attachments of every kind, at work (its spinner), with a notice.
fn composer_5269(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>, bot: bool, state: &str) {
    if bot {
        workspace.show_area(Area::Bots, window, cx);
        workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    }
    let view = if bot { workspace.bot_chat().map(|(_, view)| view.clone()) } else { workspace.conversation().cloned() };
    let Some(view) = view else { return };
    let composer = view.read(cx).composer().clone();
    let field = composer.read(cx).field().clone();
    composer.update(cx, |composer, cx| {
        composer.read_at_once(cx);
        composer.set_running(state == "working", cx);
    });
    match state {
        "typed" => field.update(cx, |field, cx| field.set_text("Move the model and mode out of the box, onto the row under it", cx)),
        "working" => field.update(cx, |field, cx| field.set_text("", cx)),
        "attachments" => {
            // (Files of every kind, in a folder of the shots' own, gone once they're drawn.)
            let folder = std::env::temp_dir().join("kuvo-shots-5269");
            let _ = std::fs::create_dir_all(&folder);
            let mut paths = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../assets/marks/kuvo-light.png")];
            for (name, words) in [
                ("composer.rs", "pub fn card(cx: &App) -> Div {\n    let c = cx.theme();\n    div()\n        .relative()\n        .rounded(radius::CARD)\n}\n"),
                ("crash-1130.log", "15:02:46.112 INFO  started\n15:02:46.380 WARN  queue slow\n15:02:47.004 ERROR composer\n15:02:47.005 ERROR at row 3\n15:02:47.210 INFO  retry\n"),
                ("NOTES.md", "# Composer notes\nThe box holds only what you write.\nThe row under it holds the controls.\n"),
                ("weeks.csv", "Week,Sent,Held\n47,1204,31\n48,1377,12\n49,1512,9\n"),
                ("shots-1130.zip", "PK\u{3}\u{4}"),
            ] {
                let path = folder.join(name);
                let _ = std::fs::write(&path, words);
                paths.push(path);
            }
            composer.update(cx, |composer, cx| composer.attach_named(paths, cx));
        }
        "notice" => composer.update(cx, |composer, cx| composer.say(Some("It didn’t stop: devbox isn’t answering"), Some("devbox isn’t answering · seen 5m"), cx)),
        // (Its box gives no context reading, as lokum's GPT-6.1 Terra bot: #5381.)
        "no-context" => composer.update(cx, |composer, cx| composer.take_context(None, cx)),
        _ => {}
    }
    if state != "typed" && state != "attachments" {
        window.focus(&field.focus_handle(cx), cx);
    }
}

/// The next prompt suggested in the message box, in the state its screen is named for (which the
/// stand-in was given: `next_prompt_said`).
fn next_prompt(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(composer) = workspace.conversation().map(|view| view.read(cx).composer().clone()) else { return };
    let state = NEXT_PROMPT.with(|state| state.get());
    let words = if state.contains("long") {
        "Swap the risotto for something without rice, then write one shopping list for all three, sorted by aisle."
    } else {
        "Make a shopping list for the risotto."
    };
    composer.update(cx, |composer, cx| {
        composer.set_suggestion(Some(kuvo_box::suggestion::Suggestion { id: "msg_r1".into(), text: words.into() }), cx);
        if state.contains("taken") {
            composer.take_suggestion(window, cx);
        }
        if state.contains("dismissed") {
            composer.dismiss_suggestion(cx);
        }
        if state.contains("file") {
            composer.attach(vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../assets/marks/kuvo-light.png")], cx);
        }
    });
    window.focus(&composer.focus_handle(cx), cx);
}

thread_local! {
    static NEXT_PROMPT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

/// What the stand-in says for a "suggest-*" screen.
fn next_prompt_said(stand_in: &StandIn, slug: &'static str) {
    NEXT_PROMPT.with(|state| state.set(slug));
    if slug == "suggest-question" {
        stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    }
    if slug.starts_with("suggest-settings-") && !slug.ends_with("-off") {
        use kuvo_box::transport::{Request, Transport as _};
        let was = BoxClient::new(stand_in.clone()).settings_page("models").ok().and_then(|page| page.row("suggestion-model").map(|row| row.revision.clone()));
        let body = serde_json::json!({ "row": "suggestion-model", "value": "openai/gpt-6", "was": was });
        stand_in.send(&Request { method: "PATCH".into(), path: "kuvo/settings/models".into(), headers: Vec::new(), body: Some(body) }).expect("a model picked");
    }
    if slug.ends_with("-signed-out") {
        stand_in.stop_suggestions("Codex isn’t signed in on this Mac, so Kuvo picks the model here.", Some(("codex-cli", "Codex")));
    }
    if slug.ends_with("-elsewhere") {
        stand_in.set_everywhere(|said| {
            said.changed.insert("suggestion-model".into(), ("studio-mini".into(), "just now".into(), serde_json::json!("automatic")));
            said.cant.insert("suggestion-model".into(), "devbox isn’t signed in to Codex, so Kuvo picks the model there.".into());
        });
    }
    if slug.ends_with("-places") {
        stand_in.set_everywhere(|said| {
            said.places.insert("openai/gpt-6".into(), "Only on This Mac, old-mini".into());
        });
    }
    if slug.ends_with("-quota") {
        stand_in.stop_suggestions("Codex’s weekly limit is used up. Suggestions start again Thursday at 09:00.", None);
    }
}

fn composer_session_empty(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, false, "empty") }
fn composer_session_typed(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, false, "typed") }
fn composer_session_attachments(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, false, "attachments") }
fn composer_session_working(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, false, "working") }
fn composer_session_notice(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, false, "notice") }
fn composer_bot_empty(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, true, "empty") }
fn composer_bot_typed(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, true, "typed") }
fn composer_bot_attachments(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, true, "attachments") }
fn composer_bot_working(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, true, "working") }
fn composer_bot_notice(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, true, "notice") }
fn composer_bot_no_context(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { composer_5269(w, window, cx, true, "no-context") }

fn bot_chat(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
}

/// Chief's conversation, as Bots opens it.
fn chief_open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_chief(window, cx);
}

/// Written to while the agent that's to answer him is on its way.
fn chief_waits(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    chief_open(workspace, window, cx);
    let Some(composer) = workspace.bot_chat().map(|(_, view)| view.read(cx).composer().clone()) else { return };
    composer.update(cx, |composer, cx| {
        composer.restore("Go through what I changed in the website and tell me what’s missing.", &[], cx);
        composer.send(cx);
    });
    workspace.read_open_at_once("ses_chief", cx);
}

/// A window that was nowhere yet, whose box is still making him.
fn chief_coming(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.restore("key".into(), window, cx);
    // ("Loading…" is quiet its first moment, on the wall's clock: drawn past it.)
    std::thread::sleep(std::time::Duration::from_millis(300));
}

/// How Chief stands for each of its screens, as a box would say it.
fn chief_setup(stand_in: &StandIn, slug: &str) {
    if slug == "chief-coming" {
        return stand_in.chief_coming();
    }
    stand_in.with_chief(!matches!(slug, "chief-needs-agent" | "chief-free-learns" | "chief-waits"));
    match slug {
        "chief-free-learns" => stand_in.set_chief(|chief| chief.free = kuvo::stand_in::bots::Free::Learns),
        "chief-waits" => stand_in.set_chief(|chief| chief.comes = Some("Claude Code".into())),
        "chief-job-added" | "chief-job-edit" => stand_in.set_bot_job(
            "bot_chief",
            "- Never more than two sessions at once.\n- Tell me every morning at nine what's red in CI.\n- Never push on Fridays.",
            NOW - 2. * 86_400_000.,
        ),
        _ => {}
    }
}
/// New Bot: ready-made bots are in the Marketplace.
fn bot_chat_elsewhere(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_wren", "ses_wren", None, window, cx);
}

/// Bring Your Bots Over: OpenClaw's Herald and Sage (new) and Docs Keeper (brought over before,
/// with two memories and a skill it hasn't yet), Hermes Agent's Scout and Quill (new).
fn import_page(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_mira", window, cx);
    workspace.import_bots(None, None, cx);
}
/// The same, with Herald's Details open.
fn import_page_details(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    import_page(workspace, window, cx);
    if let Some(page) = workspace.bot_import().cloned() {
        page.update(cx, |page, cx| page.toggle_details("open-claw-herald", cx));
    }
}
/// From Grok Bot or a backup: copy the skill, then drop or choose the ZIP.
fn import_zip(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    import_page(workspace, window, cx);
    if let Some(page) = workspace.bot_import().cloned() {
        page.update(cx, |page, cx| page.show_zip(cx));
    }
}
/// Starts bringing the selected bots over (Bringing over / Done / One-bot during & after).
fn import_apply_now(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    import_page(workspace, window, cx);
    if let Some(page) = workspace.bot_import().cloned() {
        page.update(cx, |page, cx| page.apply(cx));
    }
    if let Some(bots) = workspace.area_view(Area::Bots).cloned() {
        bots.update(cx, |view, cx| view.shown(cx));
    }
}
/// Done screen with the inline Add Key modal open for OPENAI_API_KEY (draft 05).
fn import_add_key(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    import_apply_now(workspace, window, cx);
    if let Some(page) = workspace.bot_import().cloned() {
        page.update(cx, |page, cx| {
            let need = page
                .run()
                .and_then(|r| r.bots.iter().flat_map(|b| b.needs.iter()).find(|n| n.name == "OPENAI_API_KEY"))
                .cloned();
            if let Some(need) = need {
                page.open_add_key(&need, cx);
            }
        });
    }
}
/// Herald's chat right after clicking Open: quiet 1-line bar above the composer (draft 07).
fn import_bot_chat(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    import_apply_now(workspace, window, cx);
    if let Some(page) = workspace.bot_import().cloned() {
        page.update(cx, |_, cx| {
            cx.emit(kuvo::bot_import::ImportEvent::OpenBot {
                bot: "bot_herald".into(),
                session: Some("ses_herald".into()),
            });
        });
    }
}

/// New Bot in the state `slug` is named after.
fn bot_new(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    use kuvo::bot_face::LookPart;
    const TYPED: &str = "Every Monday at 9, tell me what changed in our repositories";
    let (slug, devbox) = NEW_BOT.with(|shot| shot.borrow().clone()).expect("set up");
    let state = slug.trim_start_matches("bot-new").trim_start_matches("-narrow").trim_start_matches('-');
    if state == "loading" {
        std::mem::forget(bots_page(workspace, cx).update(cx, |page, cx| page.new_bot(cx).update(cx, |new, _| new.hold_next())));
    }
    pick(workspace, Area::Bots, "new", window, cx);
    let new = bots_page(workspace, cx).update(cx, |page, cx| page.new_bot(cx));
    let (name, composer) = new.read_with(cx, |new, _| (new.name().clone(), new.composer().clone()));
    let say = |name_said: &str, words: &str, cx: &mut Context<Workspace>| {
        name.update(cx, |field, cx| field.set_text(name_said.to_owned(), cx));
        composer.read(cx).field().clone().update(cx, |field, cx| field.set_text(words.to_owned(), cx));
    };
    new.update(cx, |new, cx| {
        new.pick_look(LookPart::Color("mint"), cx);
        new.pick_look(LookPart::Shape("loaf"), cx);
    });
    match state {
        "looks" => new.update(cx, |new, cx| {
            new.pick_look(LookPart::Color(["black", "white"].into_iter().find(|color| std::env::var_os(format!("SHOTS_{}", color.to_uppercase())).is_some()).unwrap_or("coral")), cx);
            new.pick_look(LookPart::Shape("bloom"), cx);
            new.open_looks(window, cx);
        }),
        "named" => {
            composer.update(cx, |composer, cx| composer.pick_computer(Some("key_devbox".into()), cx));
            new.update(cx, |new, cx| {
                new.pick_look(LookPart::Color("sky"), cx);
                new.pick_look(LookPart::Shape("round"), cx);
            });
            say("Mira", TYPED, cx);
        }
        "model-picker" => {
            composer.update(cx, |composer, cx| composer.open_model_picker(window, cx));
        }
        "suggestion" => new.update(cx, |new, cx| new.pick_template("garden-log", cx)),
        "files" => {
            say("", "Keep this list up to date", cx);
            composer.update(cx, |composer, cx| composer.attach(vec!["/Users/sam/Documents/suppliers.csv".into()], cx));
        }
        "making" => {
            say("", TYPED, cx);
            std::mem::forget(new.update(cx, |new, _| new.hold_next()));
            composer.update(cx, |composer, cx| composer.send(cx));
        }
        "failed" => {
            composer.update(cx, |composer, cx| composer.pick_computer(Some("key_devbox".into()), cx));
            say("", TYPED, cx);
            // (Its models read first, then it stops.)
            cx.defer(move |cx| {
                devbox.set_down(true);
                composer.update(cx, |composer, cx| composer.send(cx));
            });
        }
        "typed" | "refused" | "no-model" => {
            say("", TYPED, cx);
            if state != "typed" {
                composer.update(cx, |composer, cx| composer.send(cx));
            }
        }
        "long" => say(
            "The one that reads every supplier’s newsletter and tells the shop what’s worth ordering",
            "Every Monday at 9, read what our suppliers sent since last week, compare their prices with what we paid, and tell me what’s worth ordering again.\n\nLeave out anything we already have more than twenty of, and anything that was returned more than once this year. If a price went up by more than a tenth, say so first.\n\nPut the rest in a table: what it is, who sells it, last price, new price.\nAsk me before you write to anyone.",
            cx,
        ),
        _ => {}
    }
}
thread_local! {
    /// Which of New Bot's shots is being taken, and the computer that stops answering in one.
    static NEW_BOT: std::cell::RefCell<Option<(&'static str, StandIn)>> = const { std::cell::RefCell::new(None) };
}
fn bot_rename(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots(workspace, window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| {
        page.show_tab("settings", cx);
        page.act(BotAct::Rename, cx);
    });
}
fn bot_memory(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    // (Mira is on devbox where its computer matters.)
    let elsewhere = workspace.client().bots_said().is_ok_and(|said| said.elsewhere.iter().any(|bot| bot.id == "bot_mira"));
    pick(workspace, Area::Bots, if elsewhere { "elsewhere:bot_mira" } else { "bot:bot_mira" }, window, cx);
}
fn memory_state(slug: &str) -> &str {
    slug.trim_start_matches("bot-memory").trim_end_matches("-narrow").trim_start_matches('-')
}
/// The same, its notes still on their way.
fn bot_memory_loading(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    std::mem::forget(bots_page(workspace, cx).update(cx, |page, _| page.hold_read("read-notes")));
    bot_memory(workspace, window, cx);
}
fn mira_on_devbox(stand_in: &StandIn) -> StandIn {
    let owner = stand_in.peer_box("key_devbox").expect("devbox");
    stand_in.move_bot("bot_mira", "devbox");
    owner.add_bot("bot_mira", "Mira", serde_json::json!({ "color": "sky", "shape": "round", "face": "calm" }));
    let line = kuvo_box::bots::BotChange {
        job_line: Some("Looks after the website".into()),
        model: Some(serde_json::from_value(serde_json::json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" })).expect("its model")),
        ..Default::default()
    };
    BoxClient::new(owner.clone()).change_bot("bot_mira", &line).expect("devbox's Mira");
    owner
}
/// The bots' stand-in for each of Memory's screens, before the window opens.
fn bot_memory_setup(stand_in: &StandIn, state: &str) {
    let owner = if matches!(state, "failed" | "away" | "away-none" | "lost" | "older" | "unsure" | "find-away" | "find-open") {
        mira_on_devbox(stand_in)
    } else {
        stand_in.clone()
    };
    owner.shop_notes("bot_mira");
    match state {
        "empty" => owner.set_bot_memory("bot_mira", None),
        "one" => owner.set_bot_memory("bot_mira", Some("Sam likes short answers: what happened first, then what there is to do.\n\nNo messages between 21:00 and 8:00 unless the shop is down.")),
        "failed" | "away-none" => owner.bot_notes_readable(false),
        "text-coming" | "find-partly" => owner.bot_notes_wordless(),
        "older" => owner.bot_notes_on_page(),
        "partly" => {
            owner.break_bot_note("bot_mira", "memory/scan.md");
            owner.bot_notes_partly(Some("Couldn’t check the memory folder."));
        }
        _ => {}
    }
}
/// Memory as it's come to in each of its screens: what was pressed, and what the bot or its
/// computer did meanwhile.
fn bot_memory_states(page: &gpui::Entity<BotsView>, stand_in: &StandIn, state: &str, window_is_wide: bool, cx: &mut gpui::App) {
    const PHONE: &str = "memory/phone-first.md";
    const MINE: &str = "Every picture of a change starts with the phone, then the wide window.\n\n**Why:** 78% of visits came from a phone in December, and Sam looks at everything there.";
    const THEIRS: &str = "Every picture of a change starts with the phone, then the wide window.\n\n**Why:** 74% of visits came from a phone since the sale, and Sam looks at everything there.";
    page.update(cx, |page, cx| {
        let away = |page: &mut BotsView, cx: &mut Context<BotsView>| {
            stand_in.bot_computer_away("bot_mira", Some(NOW - 3. * 3_600_000.));
            let said = BoxClient::new(stand_in.clone()).bots_said().expect("the bots");
            page.set_said(kuvo::areas::Reading::Ready(said), cx);
        };
        if state == "away-none" {
            away(page, cx);
        }
        page.show_tab("memory", cx);
        match state {
            "open" | "scrolled" | "away" | "stale" | "text-coming" | "older" => {
                page.toggle_note(if state == "scrolled" { "MEMORY.md" } else { PHONE }, cx);
                if state == "away" {
                    away(page, cx);
                }
                if state == "stale" {
                    stand_in.bot_notes_readable(false);
                    page.show_tab("memory", cx);
                }
            }
            "edit" | "draft" | "conflict" | "removed" | "discarded" | "lost" => {
                page.edit_note(PHONE, cx);
                page.write_note(MINE, cx);
                match state {
                    "draft" => page.show_tab("memory", cx),
                    "conflict" => {
                        stand_in.write_bot_note("bot_mira", PHONE, THEIRS, 0.);
                        page.save_note(cx);
                    }
                    "removed" => {
                        stand_in.remove_bot_note("bot_mira", PHONE);
                        page.save_note(cx);
                    }
                    "discarded" => page.cancel_note(cx),
                    "lost" => {
                        stand_in.peer_box("key_devbox").expect("devbox").bot_notes_cut(true);
                        page.save_note(cx);
                    }
                    _ => {}
                }
            }
            "menu" => page.toggle_note(PHONE, cx),
            "gone" | "gone-two" | "changed" | "unsure" => {
                if state == "changed" {
                    stand_in.write_bot_note("bot_mira", PHONE, THEIRS, 0.);
                }
                if state == "unsure" {
                    stand_in.peer_box("key_devbox").expect("devbox").bot_notes_cut(true);
                }
                page.remove_note(PHONE, cx);
                if state == "gone-two" {
                    page.remove_note("memory/prices.md", cx);
                }
            }
            "find" => page.look_for("picture", cx),
            "find-text" => page.look_for("visits came", cx),
            "find-none" => page.look_for("wholesale", cx),
            "find-partly" => page.look_for("phone", cx),
            "find-away" | "find-open" => {
                away(page, cx);
                // (Narrow, the words stand there, and a button opens the field in their place.)
                if window_is_wide || state == "find-open" {
                    page.look_for("picture", cx);
                }
            }
            _ => {}
        }
        if state == "scrolled" {
            page.scroll_page(px(420.));
        }
        cx.notify();
    });
}
fn job_state(slug: &str) -> &str {
    slug.trim_start_matches("bot-job").trim_end_matches("-narrow").trim_start_matches('-')
}
fn bot_job(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_memory(workspace, window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| page.show_tab("job", cx));
}
/// The bots' stand-in for each of Job's screens, before the window opens.
fn bot_job_setup(stand_in: &StandIn, state: &str) {
    let owner = if state == "away" { mira_on_devbox(stand_in) } else { stand_in.clone() };
    if state == "none" {
        let empty = kuvo_box::bots::BotChange {
            job_line: Some(String::new()), job_details: Some(String::new()), ..Default::default()
        };
        BoxClient::new(owner.clone()).change_bot("bot_mira", &empty).expect("Mira without a job");
        owner.set_bot_work("bot_mira", Vec::new());
        owner.set_bot_now("bot_mira", serde_json::json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW }));
    } else {
        owner.shop_job("bot_mira");
    }
}
/// Job as it's come to in each of its screens.
fn bot_job_states(page: &gpui::Entity<BotsView>, stand_in: &StandIn, state: &str, cx: &mut gpui::App) {
    const MORE: &str = "Look after the website of the shop: keep it working, keep it quick, and make it a little better every week. Sam decides what goes live.\n\n## What to do without asking\n- Look at the site every weekday at 8:00, on a phone and on a wide window. Fix what’s broken and tell Sam in one line.\n- Move the blog to the new editor, eight posts at a time, oldest first.\n\n## What to ask first\n- Anything that goes live.\n- Anything that costs money, even a trial.";
    page.update(cx, |page, cx| {
        if state == "away" {
            stand_in.bot_computer_away("bot_mira", Some(NOW - 3. * 3_600_000.));
            let said = BoxClient::new(stand_in.clone()).bots_said().expect("the bots");
            page.set_said(kuvo::areas::Reading::Ready(said), cx);
        }
        if matches!(state, "edit" | "edit-scrolled" | "draft" | "saving" | "refused" | "discarded" | "conflict") {
            page.edit_job(cx);
        }
        if matches!(state, "edit" | "draft" | "saving" | "refused" | "discarded") {
            page.job_fields().1.clone().update(cx, |field, cx| field.set_text(MORE, cx));
        }
        match state {
            "scrolled" | "edit-scrolled" => page.scroll_page(px(420.)),
            "draft" => page.show_tab("job", cx),
            "saving" => {
                std::mem::forget(page.hold_read("bot_mira/profile"));
                page.save_job(cx);
            }
            "refused" => {
                stand_in.bots_changeable(false);
                page.save_job(cx);
            }
            "discarded" => page.cancel_job(cx),
            "conflict" => {
                let job = page.job_fields().1.read(cx).text().to_owned();
                page.job_fields().1.clone().update(cx, |field, cx| field.set_text(job.replace("every weekday at 8:00", "every morning at 7:00"), cx));
                stand_in.bot_changes_job(Some("Chief"), "bot_mira", &job.replace("every weekday at 8:00", "every Monday and Thursday"), NOW);
                page.save_job(cx);
            }
            _ => {}
        }
        cx.notify();
    });
}
/// The tab, and what's shown of it.
fn work_state(slug: &str) -> (bool, &str) {
    let slug = slug.trim_end_matches("-narrow");
    match slug.strip_prefix("bot-settings") {
        Some(state) => (true, state.trim_start_matches('-')),
        None => (false, slug.trim_start_matches("bot-work").trim_start_matches('-')),
    }
}
fn bot_work(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_memory(workspace, window, cx);
}
/// The same, what it can be set to still on its way.
fn bot_work_loading(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    std::mem::forget(bots_page(workspace, cx).update(cx, |page, _| page.hold_offers()));
    bot_work(workspace, window, cx);
}
/// A bot's sessions: `ended` of them long done.
fn shop_work(stand_in: &StandIn, ended: usize) {
    const TITLES: [&str; 8] = [
        "Check the site on a phone and a wide window", "Shorter words on the class page", "Move posts 7 to 14 to the new editor", "Why the basket was slow on Saturday",
        "New opening hours on every page", "Photos of the spring workshops", "Answer the two questions about shipping", "Fix the broken link in the newsletter",
    ];
    let session = |id: String, title: &str, state: &str, ago: f64| serde_json::json!({ "session": id, "title": title, "folder": "/home/sam/website", "project": "website", "state": state, "started": NOW - ago * 60_000. });
    let mut sessions = vec![
        session("ses_shop_1".into(), "Which hero photo for the winter sale?", "asking", 24.),
        session("ses_shop_2".into(), "Move posts 15 to 22 to the new editor", "working", 65.),
    ];
    sessions.extend((0..ended).map(|at| session(format!("ses_done_{at}"), TITLES[at % TITLES.len()], if at == 3 { "failed" } else { "finished" }, 480. + 610. * at as f64)));
    stand_in.set_bot_work("bot_mira", sessions);
}
fn bot_work_setup(stand_in: &StandIn, slug: &str) {
    let (settings, state) = work_state(slug);
    stand_in.shop_job("bot_mira");
    if settings {
        stand_in.bot_offers_fail(state == "failed");
        return;
    }
    if state == "none" {
        stand_in.set_bot_work("bot_mira", Vec::new());
        stand_in.set_bot_wakes("bot_mira", Vec::new(), Vec::new());
        return;
    }
    shop_work(stand_in, if matches!(state, "many" | "all" | "all-foot" | "older-failed") { 2_312 } else { 3 });
    stand_in.older_rows_fail(state == "older-failed");
    let long = state == "long";
    let summary = if long { "Look at the site on a phone and on a wide window, fix what’s broken, and tell Sam in one line what changed since yesterday" } else { "Check the site on a phone and a wide window" };
    stand_in.set_bot_wakes(
        "bot_mira",
        vec![serde_json::json!({ "id": "morning", "due": (NOW + 14. * 3_600_000.) / 1000., "every": "1d", "summary": summary, "cancelKey": "morning" })],
        vec![serde_json::json!({ "letters": "w1", "next": (NOW + 600_000.) / 1000., "every": "10m", "summary": "New reviews in the shop" })],
    );
    if state.starts_with("paused") {
        paused_wakes(stand_in, slug);
    }
    let mut queue = serde_json::json!({ "items": (0..3).map(|at| serde_json::json!({ "id": format!("i{at}"), "title": "An item", "status": "todo" })).collect::<Vec<_>>(), "statuses": [{ "id": "todo", "name": "Todo", "closed": false }] });
    if state == "partial" {
        queue["pendingComputers"] = serde_json::json!([{ "id": "key_devbox", "name": "devbox" }]);
    }
    stand_in.bot_page_queue(Some(if state == "queue-failed" { serde_json::Value::Null } else { queue }));
}
/// What's pressed once the page is drawn: a row, whether at its end, and the keys after it.
fn work_pressed(state: &str) -> Option<(&'static str, bool, &'static [&'static str])> {
    match state {
        "menu" => Some(("morning", true, &[])),
        "cancel" | "cancelling" => Some(("morning", true, &["down", "enter"])),
        _ => None,
    }
}
fn bot_work_states(page: &gpui::Entity<BotsView>, slug: &str, cx: &mut gpui::App) {
    let (settings, state) = work_state(slug);
    page.update(cx, |page, cx| {
        page.show_tab(if settings { "settings" } else { "work" }, cx);
        match state {
            "cancelling" => std::mem::forget(page.hold_read("bot_mira/stop")),
            "paused-ask" => page.ask_to_allow(Some("build".into()), cx),
            _ => {}
        }
        if matches!(state, "all" | "all-foot" | "older-failed") {
            page.show_sessions(cx);
        }
    });
}
/// The tab, and how its computer stands.
fn on_devbox(slug: &str) -> (&str, &str) {
    slug.trim_start_matches("bot-on-devbox-").trim_end_matches("-narrow").split_once('-').expect("a tab and a state")
}
fn bot_on_devbox(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_memory(workspace, window, cx);
}
/// The same, its page still on its way.
fn bot_on_devbox_held(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots_page(workspace, cx).update(cx, |page, _| {
        std::mem::forget(page.hold_read("read-page"));
        std::mem::forget(page.hold_read("read-notes"));
    });
    bot_memory(workspace, window, cx);
}
fn devbox_away(stand_in: &StandIn, asleep: bool) {
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
    if asleep {
        let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z").saying(
            serde_json::json!({ "standby": { "words": "Standby · wakes automatically" }, "botStatus": { "asleep": true, "words": "Asleep on devbox" } }),
            serde_json::json!({ "reach": "away", "title": "Available" }),
        );
        sandbox.key = Some("key_devbox".into());
        stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    } else {
        stand_in.peer_box("key_devbox").expect("devbox").set_down(true);
    }
    stand_in.bot_computer_away("bot_mira", Some(NOW - 3. * 3_600_000.));
}
/// How devbox's wakes end in a picture: on its way for good, or refused.
fn devbox_wakes(stand_in: &StandIn, state: &str) {
    if state.starts_with("unwoken") {
        stand_in.refuse_wakes(Some("Couldn’t wake devbox."));
    } else {
        stand_in.hold_wakes();
    }
}
/// devbox went to sleep after its bot's page was read here.
fn asleep_after(workspace: &mut Workspace, stand_in: &StandIn, cx: &mut Context<Workspace>) {
    devbox_away(stand_in, true);
    workspace.read_bots_at_once(cx);
    workspace.read_at_once(cx);
}
/// It's up, as the lists hear a moment after its wake ended.
fn asleep_no_more(workspace: &mut Workspace, stand_in: &StandIn, cx: &mut Context<Workspace>) {
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
    let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some("key_devbox".into());
    stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    stand_in.bot_computer_away("bot_mira", None);
    workspace.read_bots_at_once(cx);
    workspace.read_at_once(cx);
}
/// What's asked of a rented computer that sleeps, by a screen's name (`asleep-move-waking`).
fn asleep_asks(workspace: &mut Workspace, slug: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    match slug.split('-').nth(1) {
        Some("move") => {
            let (client, target) = (workspace.client().clone(), MoveTarget::new(MoveKind::Bot, "bot_mira"));
            let place = client.move_places_from(&target, "key_devbox").expect("move places").places.remove(0);
            workspace.moves().update(cx, |view, cx| view.pick_asleep(client.peer("key_devbox").expect("devbox"), target, place, window, cx));
        }
        Some("remove") => workspace.ask_remove_project("key_devbox:/home/sam/billing", window, cx),
        Some("models") => workspace.landing().clone().update(cx, |landing, cx| landing.pick_computer(Some("key_devbox".into()), cx)),
        _ => workspace.trigger_session_action("ses_invoices", "delete", kuvo::session_menu::PopoverAnchor::Row("session-project:ses_invoices".into()), window, cx),
    }
}
/// Its question, which wakes nothing, answered.
fn asleep_confirms(workspace: &mut Workspace, slug: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    match slug.split('-').nth(1) {
        Some("move") => {
            let view = workspace.moves().clone();
            if slug.starts_with("asleep-move-sessions") {
                view.update(cx, |view, cx| view.tick_sessions(false, cx));
            }
            window.defer(cx, move |window, cx| view.update(cx, |view, cx| view.submit(window, cx)));
        }
        Some("remove") => {
            workspace.pick_delete_folder(slug.ends_with("-again"), cx);
            workspace.remove_project(cx);
        }
        Some("models") => {
            let landing = workspace.landing().clone();
            window.defer(cx, move |window, cx| {
                landing.update(cx, |landing, cx| landing.open_model_picker(window, cx));
            });
        }
        _ => {
            if let Some(kuvo::session_menu::ActivePopover::Delete { view, .. }) = &workspace.session_menu().active_popover {
                let view = view.clone();
                window.defer(cx, move |window, cx| view.update(cx, |view, cx| view.confirm_delete(window, cx)));
            }
        }
    }
}
/// What only it knows, and says once it’s up.
fn devbox_knows_more(stand_in: &StandIn) {
    let owner = stand_in.peer_box("key_devbox").expect("devbox");
    owner.set_move_scenario(MoveScenario::SideChats);
    owner.keep_project_folders("Its folder stays: a session is still working there.");
    owner.keep_worktree_changes("ses_invoices");
}
fn bot_on_devbox_setup(stand_in: &StandIn, state: &str) {
    let owner = mira_on_devbox(stand_in);
    owner.shop_job("bot_mira");
    owner.shop_notes("bot_mira");
    let session = |id: &str, title: &str, state: &str, ago: f64| serde_json::json!({ "session": id, "title": title, "folder": "/home/sam/website", "project": "website", "state": state, "started": NOW - ago * 60_000. });
    owner.set_bot_work("bot_mira", vec![
        session("ses_shop_1", "Which hero photo for the winter sale?", "asking", 24.),
        session("ses_shop_2", "Move posts 15 to 22 to the new editor", "working", 65.),
        session("ses_shop_3", "Check the site on a phone and a wide window", "finished", 480.),
        session("ses_shop_4", "Shorter words on the class page", "finished", 1500.),
    ]);
    match state {
        "away-many" => shop_work(&owner, 2_312),
        "away-empty" => {
            owner.set_bot_job("bot_mira", "", NOW);
            owner.set_bot_memory("bot_mira", None);
            owner.set_bot_work("bot_mira", Vec::new());
        }
        "failed" => owner.bots_readable(false),
        "away-none" => devbox_away(stand_in, false),
        "waking-none" | "unwoken-none" => {
            devbox_away(stand_in, true);
            devbox_wakes(stand_in, state);
        }
        _ => {}
    }
}
/// The page once its computer went, and what was saved to it then.
fn bot_on_devbox_states(workspace: &mut Workspace, stand_in: &StandIn, slug: &str, cx: &mut Context<Workspace>) {
    let (tab, state) = on_devbox(slug);
    let page = bots_page(workspace, cx);
    page.update(cx, |page, cx| page.show_tab(tab, cx));
    if matches!(state, "away" | "away-many" | "away-empty" | "asleep" | "waking" | "unwoken") {
        devbox_away(stand_in, !state.starts_with("away"));
        devbox_wakes(stand_in, state);
        workspace.read_bots_at_once(cx);
        workspace.read_at_once(cx);
    }
}
/// What's saved to it once the page heard that it sleeps.
fn bot_on_devbox_saves(workspace: &Workspace, slug: &str, cx: &mut Context<Workspace>) {
    let (tab, state) = on_devbox(slug);
    if matches!(state, "waking" | "unwoken") {
        bots_page(workspace, cx).update(cx, |page, cx| {
            if tab == "job" {
                page.edit_job(cx);
                page.job_fields().1.clone().update(cx, |field, cx| field.set_text("Look after the website of the shop: keep it working, keep it quick, and make it a little better every week. Sam decides what goes live.\n\n## What to ask first\n- Anything that goes live.\n- Anything that costs money, even a trial.", cx));
                page.save_job(cx);
            } else {
                page.edit_note("memory/phone-first.md", cx);
                page.write_note("Every picture of a change starts with the phone, then the wide window.\n\n**Why:** 78% of visits came from a phone in December.", cx);
                page.save_note(cx);
            }
        });
    }
}
fn bot_look(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots(workspace, window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| page.act(BotAct::EditLook, cx));
}
fn bot_delete(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots(workspace, window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| page.act(BotAct::Delete, cx));
}
/// A bot that lives on a computer that's away, with what the box holds for it.
fn bot_held(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "elsewhere:bot_scout", window, cx);
}
/// A change a computer turned down, in the box's words.
fn bot_waiting(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "elsewhere:bot_scout", window, cx);
}
/// A bot that lives on another of your computers, as the box lists it, with nothing waiting.
fn bot_elsewhere(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "elsewhere:bot_wren", window, cx);
}
/// A bot here whose making never finished: said so, with only Delete.
fn bot_unfinished_here(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Bots, "bot:bot_docs", window, cx);
}
/// Deleting it: what that computer's delete takes with it, in the box's words.
fn bot_elsewhere_delete(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_elsewhere(workspace, window, cx);
    bots_page(workspace, cx).update(cx, |page, cx| page.act(BotAct::Delete, cx));
}
/// The pointer rests on a session's row, so its card shows.
fn rest_on(workspace: &mut Workspace, session: &str, cx: &mut Context<Workspace>) {
    workspace.set_hovered_row(Some(format!("session-project:{session}")), cx);
}
fn pull_card_running(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(w, "ses_signup", cx) }
fn pull_card_plain(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(w, "ses_push", cx) }
fn pull_card_failing(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(w, "ses_limits", cx) }
fn pull_card_conflicts(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(w, "ses_deeplinks", cx) }
fn pull_card_approved(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(w, "ses_webhook", cx) }
fn pull_card_merged(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(w, "ses_lighthouse", cx) }
/// Nothing picked.
fn bot_none(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
}
/// A bot's page in a narrow window (its sidebar folded away).
fn bot_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bots(workspace, window, cx);
}

fn queue(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_status(workspace, window, cx);
}

/// The Work Queue's page view.
fn queue_page(workspace: &Workspace, cx: &gpui::App) -> gpui::Entity<QueueView> {
    workspace.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page().cloned()).expect("the Work Queue")
}
fn queue_all(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Queue, window, cx);
}
/// Start Empty's question, where the saved list is gone.
fn queue_missing_asks(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::StartEmpty, cx));
}
fn queue_missing_starts(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_missing_asks(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.save_sheet(cx));
}
/// A row as the pointer rests on it.
fn queue_row_hover(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.hover_for_shot("wqi_233", cx));
}
fn queue_loading(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.show_loading_for_shot(cx));
}
/// The whole queue with some of its status chips on.
fn queue_statuses(workspace: &mut Workspace, statuses: &[&str], window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| {
        for status in statuses {
            page.act(QueueAct::PickStatus((*status).into()), cx);
        }
    });
}
fn queue_status(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_statuses(workspace, &["todo"], window, cx);
}
/// The open items without a label: their row under Labels, picked.
fn queue_no_label(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, kuvo::queue::NO_LABEL_KEY, window, cx);
}
fn queue_label(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, "label:lbl_design", window, cx);
}
/// A label's list with a status chip on: the two combined.
fn queue_label_status(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_label(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::PickStatus("todo".into()), cx));
}
/// What's closed, and what's deleted.
fn queue_done(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_statuses(workspace, &["done", "canceled"], window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::ShowDeleted(true), cx));
}
fn queue_filtered(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| {
        page.act(QueueAct::AddFilter(Filter::Owner { owner: "bot_wren".into(), name: "Wren".into() }), cx);
        page.act(QueueAct::AddFilter(Filter::Owner { owner: "bot_scout".into(), name: "Scout".into() }), cx);
    });
}
fn queue_search(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    let field = queue_page(workspace, cx).read(cx).search_field().clone();
    field.update(cx, |field, cx| field.set_text("docs", cx));
}
fn queue_item(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, "item:wqi_231", window, cx);
}
/// Link Item over an item's page: the kinds, its search, the items to pick from.
fn queue_link_item(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.open_link_item(cx));
}
/// Changing an item on its page: its status's menu, and its labels'.
fn queue_item_status(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::Pick { target: Target::Item("wqi_231".into()), field: Field::Status }, cx));
}
fn queue_item_labels(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::Pick { target: Target::Item("wqi_231".into()), field: Field::Labels }, cx));
}
/// One on a computer that's away, as it last told it.
fn queue_item_elsewhere(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, "item:wqi_242", window, cx);
}
/// An item for a bot on another of your computers.
fn queue_item_for_wren(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, "item:wqi_236", window, cx);
}
/// An issue GitHub closed.
fn queue_item_done(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Queue, "item:wqi_250", window, cx);
}
/// New Item, written.
fn queue_writing(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> gpui::Entity<QueueView> {
    queue_all(workspace, window, cx);
    let page = queue_page(workspace, cx);
    page.update(cx, |page, cx| page.act(QueueAct::New, cx));
    let (title, body) = page.read_with(cx, |page, _| (page.item_fields().0.clone(), page.item_fields().1.clone()));
    title.update(cx, |field, cx| field.set_text("A status page for the API", cx));
    body.update(cx, |field, cx| field.set_text("Uptime for the last 90 days, and what's wrong now.\n\n- One line per service\n- Incidents, newest first", cx));
    page
}
fn queue_new(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_writing(workspace, window, cx);
}
fn queue_new_empty(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::New, cx));
}

fn queue_new_enlarged(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_empty(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::ToggleEditorSize, cx));
}

fn queue_new_picture(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_empty(workspace, window, cx);
    let page = queue_page(workspace, cx);
    let (title, body, composer) = page.read_with(cx, |page, _| {
        (page.item_fields().0.clone(), page.item_fields().1.clone(), page.item_composer().clone())
    });
    title.update(cx, |field, cx| field.set_text("Tighten the Work Queue layout", cx));
    body.update(cx, |field, cx| field.set_text("The current Work Queue leaves a large gap between groups.", cx));
    let image = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../shots/sidebar-c-queue-light.png");
    composer.update(cx, |composer, cx| composer.attach_named([image], cx));
    body.update(cx, |field, cx| field.replace_selection("Keep the group names and counts visible.", cx));
}

fn queue_collapsed_lanes(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| {
        for status in ["needs-you", "in-review", "in-progress", "waiting", "todo", "backlog"] {
            page.act(QueueAct::Fold(status.into()), cx);
        }
    });
}

/// New Item with one of its chips' menus open.
fn queue_new_with(field: Field, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let page = queue_writing(workspace, window, cx);
    page.update(cx, |page, cx| page.act(QueueAct::Pick { target: Target::New, field }, cx));
}
fn queue_new_status(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_with(Field::Status, workspace, window, cx);
}
fn queue_new_priority(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_with(Field::Priority, workspace, window, cx);
}
fn queue_new_assignee(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_with(Field::Assignee, workspace, window, cx);
}
fn queue_new_due(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_with(Field::Due, workspace, window, cx);
}
fn queue_new_labels(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_with(Field::Labels, workspace, window, cx);
}
fn queue_new_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_new_with(Field::Priority, workspace, window, cx);
}
/// An item's description being written in place.
fn queue_edit(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.write_body(cx));
}
/// An item opened from the whole list, as from its row: its place among the list's items.
fn queue_item_from_list(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::Open("wqi_231".into()), cx));
    // (Shown now, as the area picks it, so what's done to its page next lands on it.)
    pick(workspace, Area::Queue, "item:wqi_231", window, cx);
}
/// The list with a lane folded, a sub-item under its parent and an item at work.
fn queue_lanes(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::Fold("waiting".into()), cx));
}
/// The item page scrolled to its activity, under its pinned bar.
fn queue_item_activity(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item_from_list(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.scroll_page_to_activity(cx));
}
/// The description being written, a line added.
fn queue_item_describe(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item_from_list(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.write_body(cx));
    let body = queue_page(workspace, cx).read(cx).item_fields().1.clone();
    body.update(cx, |field, cx| {
        let end = field.text().len();
        field.select_range(end..end, cx);
        field.replace_selection("\n\nAlso keep the password hint visible after the error.", cx);
    });
}
/// The list, with an item at work (a spinner, one line).
fn queue_progress(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_statuses(workspace, &["in-progress"], window, cx);
}
fn queue_label_new(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
    let page = queue_page(workspace, cx);
    page.update(cx, |page, cx| page.act(QueueAct::NewLabel, cx));
    let name = page.read_with(cx, |page, _| page.name_field().clone());
    name.update(cx, |field, cx| field.set_text("Performance", cx));
}
fn queue_label_edit(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_label(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::EditLabel("lbl_design".into()), cx));
}
fn queue_label_remove(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_label(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::RemoveLabel("lbl_design".into()), cx));
}
/// A change the box turned down: an item on a computer that isn't answering.
fn queue_refused(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_statuses(workspace, &["waiting"], window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::Delete("wqi_242".into()), cx));
}
fn queue_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_all(workspace, window, cx);
}
fn queue_item_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item(workspace, window, cx);
}

fn computers(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "computer:key_devbox", window, cx);
}

fn computer_this(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "this", window, cx);
}
fn computer_away(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "computer:key_studio", window, cx);
}
fn computer_older(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "computer:key_old", window, cx);
}
fn computer_shared(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "computer:key_build", window, cx);
}
/// The setup's account read again, as the window does once it's connected.
fn account_read(workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    workspace.account().clone().update(cx, |account, cx| account.refresh(cx));
}
fn c2a_all(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    computer_this(workspace, window, cx);
}
/// #5065: the account of the shots of rented sandboxes: "Sandbox" as its box says it in each, and
/// "Sandbox 2" beside it, ready.
fn r5065_cloud(slug: &str) -> kuvo::stand_in::cloud::Cloud {
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
    use serde_json::json;
    let standby = (json!({ "standby": { "words": "Standby · wakes automatically" } }),
        json!({ "reach": "away", "title": "Available", "reachTitles": { "away": "Available", "connecting": "Waking…" }, "detail": "Standby · wakes automatically", "atWork": [], "working": 0 }));
    let (state, (said, row)) = match slug {
        "r5065-renewal-failed" => ("renewal_failed", (json!({}), json!({}))),
        "r5065-standby" | "r5065-standby-page" => ("ready", standby),
        "r5065-waking-row" => ("ready", (json!({}), json!({ "reach": "connecting", "title": "Waking…", "reachTitles": { "away": "Waking…", "connecting": "Waking…" }, "atWork": [], "working": 0 }))),
        _ => ("ready", (json!({ "granted": true, "grant": { "title": "Medium sandbox · Complimentary grant", "words": "Managed outside billing, no renewal or charge." } }), json!({}))),
    };
    Cloud::signed_in(vec![
        Sandbox::new("Sandbox", "pro", "monthly", state, "2027-01-02T00:00:00.000Z").saying(said, row),
        Sandbox::new("Sandbox 2", "starter", "monthly", "ready", "2027-01-05T00:00:00.000Z"),
    ], Licence::Included)
}

/// devbox as a rented sandbox that stands as `state`.
fn sandbox_page_stands(stand_in: &StandIn, state: &str) {
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
    use serde_json::json;
    if state == "ended" {
        return stand_in.cloud(kuvo::stand_in::ended::cloud("bots"));
    }
    let waking = |words: &str| (json!({ "botStatus": { "asleep": false, "words": words } }), json!({ "reach": "connecting", "title": "Waking…", "reachTitles": { "connecting": "Waking…", "away": "Waking…" } }));
    let (said, row) = match state {
        "awake" | "woken" => (json!({}), json!({ "reach": "connected" })),
        "waking" | "waking-unread" => waking("Waking Sandbox…"),
        "slow" => waking("Taking longer than usual…"),
        "updating" | "connecting" => (json!({}), json!({ "reach": "connecting", "title": "Connecting…" })),
        _ => (json!({ "standby": { "words": "Standby · wakes automatically" }, "botStatus": { "asleep": true, "words": "Asleep on Sandbox" } }), json!({ "reach": "away", "title": "Available" })),
    };
    let mut sandbox = Sandbox::new("Sandbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z").saying(said, row);
    sandbox.key = Some("key_devbox".into());
    sandbox.row["name"] = json!("Sandbox");
    stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
}
/// Its page read while it was awake, for those that show it as it was.
fn sandbox_page_read(workspace: &mut Workspace, stand_in: &StandIn, state: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    if state.contains("unread") || matches!(state, "woken" | "ended" | "away" | "away-connecting") {
        return;
    }
    sandbox_page_stands(stand_in, "awake");
    workspace.read_at_once(cx);
    account_read(workspace, cx);
    pick(workspace, Area::Settings, "computer:key_devbox", window, cx);
}
/// Its page as it stands.
fn sandbox_page(workspace: &mut Workspace, stand_in: &StandIn, state: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let key = match state { "ended" => "computer:key_sb_Sandbox", "away" | "away-connecting" => "computer:key_studio", _ => "computer:key_devbox" };
    match state {
        "away" | "away-connecting" => {
            if state == "away-connecting" { stand_in.row_says("key_studio", serde_json::json!({ "reach": "connecting", "title": "Connecting…" })); }
        }
        _ => sandbox_page_stands(stand_in, state),
    }
    if state == "updating" { stand_in.fleet_phase(3); }
    if state == "woken" { stand_in.peer_box("key_devbox").expect("devbox").hold_settings_tabs(true); }
    if state.starts_with("unwoken") { stand_in.refuse_wakes(Some("Couldn’t wake Sandbox")); }
    workspace.read_at_once(cx);
    account_read(workspace, cx);
    pick(workspace, Area::Settings, key, window, cx);
    let view = workspace.area_view(workspace.area()).and_then(|view| view.read(cx).settings().cloned()).expect("Settings");
    if state == "storage-unread" { view.update(cx, |view, cx| view.set_place("storage", cx)); }
    if state.starts_with("unwoken") { view.update(cx, |view, cx| view.try_again(cx)); }
}

/// #5065: the rented sandbox's page.
fn r5065_page(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    pick(workspace, Area::Settings, "computer:key_sb_Sandbox", window, cx);
}
/// #5065: a conversation on the rented sandbox, opened while it's on standby: its last copy at
/// once, and its box's words for waking it.
fn r5065_conversation(workspace: &mut Workspace, wake: Option<kuvo_box::messages::RentalWake>, cx: &mut Context<Workspace>) {
    r5065_conversation_of(workspace, "ses_recipes", wake, cx);
}
fn r5065_conversation_of(workspace: &mut Workspace, session: &str, wake: Option<kuvo_box::messages::RentalWake>, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    let view = workspace.conversation().expect("the conversation").clone();
    let client = view.read(cx).client().clone();
    let mut conversation = kuvo::conversation::read_now(&client, session).expect("the conversation");
    conversation.running = false;
    conversation.away = Some(kuvo_box::messages::Away {
        computer: kuvo_box::messages::AwayComputer { id: "key_sb_Sandbox".into(), name: "Sandbox".into() },
        last_seen: None,
        updating: false,
        back_at: None,
        standby: true,
        missing: false,
    });
    conversation.wake = wake;
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
}
fn r5065_wake(state: &str, message: &str, retry: Option<&str>) -> Option<kuvo_box::messages::RentalWake> {
    Some(kuvo_box::messages::RentalWake { state: state.into(), message: message.into(), retry: retry.map(str::to_owned) })
}
fn r5065_waking(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    r5065_conversation(workspace, r5065_wake("starting", "Waking Sandbox…", None), cx);
}
fn r5065_delayed(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    r5065_conversation(workspace, r5065_wake("delayed", "Taking longer than usual…", None), cx);
}
fn r5065_wake_failed(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    r5065_conversation(workspace, r5065_wake("retry", "Couldn’t wake Sandbox", Some("Try Again")), cx);
}
/// Beside a sleeping sandbox's conversation: the tab that's there as the panel opens.
fn standby_panel_open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_read_at_once("ses_invoices", window, cx);
    workspace.panel().clone().update(cx, |panel, cx| panel.restore_tab(Kind::Terminal(0), cx));
    workspace.toggle_panel(cx);
}
/// A terminal opened there while its conversation wakes it, and once that couldn't be done.
fn standby_panel(workspace: &mut Workspace, stand_in: &StandIn, slug: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let owner = kuvo_box::BoxClient::new(stand_in.peer_box("key_devbox").expect("devbox"));
    workspace.open_read_at_once("ses_invoices", window, cx);
    let view = workspace.conversation().expect("the conversation").clone();
    // (Read as it stood before it slept.)
    stand_in.finish_wake("key_devbox");
    let mut conversation = kuvo::conversation::read_now(&owner, "ses_invoices").expect("the conversation");
    devbox_away(stand_in, true);
    conversation.away = Some(kuvo_box::messages::Away {
        computer: kuvo_box::messages::AwayComputer { id: "key_devbox".into(), name: "devbox".into() },
        last_seen: None,
        updating: false,
        back_at: None,
        standby: true,
        missing: false,
    });
    conversation.wake = if slug.ends_with("-failed") { r5065_wake("retry", "Couldn’t wake devbox", Some("Try Again")) } else { r5065_wake("starting", "Waking devbox…", None) };
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    workspace.show_panel(Kind::Terminal(0), cx);
}
/// Its Files and terminal tabs say it wakes as its conversation does.
fn r5065_files_waking(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Files, cx);
    r5065_conversation_of(workspace, "ses_signup", r5065_wake("starting", "Waking Sandbox…", None), cx);
}
fn r5065_terminal_wake_failed(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Terminal(0), cx);
    r5065_conversation_of(workspace, "ses_signup", r5065_wake("retry", "Couldn’t wake Sandbox", Some("Try Again")), cx);
}
/// A rented sandbox's page.
fn c2a_sandbox(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    pick(workspace, Area::Settings, "computer:key_sb_ci-runner", window, cx);
}
fn plans_view(workspace: &Workspace, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::plans::page::PlansView>> {
    computers_page(workspace, cx).and_then(|page| page.read(cx).plans().cloned())
}
fn p1b_plans(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    workspace.show_in_computers("plans", window, cx);
}
/// On sale, signed in: only the licence picked, the glow on its row.
fn p1b_picked(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_plans(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| plans.pick(Some(kuvo::plans::page::Choice::Licence), cx));
    }
}
/// Yearly, Large picked, with a work licence bought on its own (it ends with Large).
fn p1b_yearly(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_plans(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| {
            plans.set_billing(kuvo_box::plans::Billing::Yearly, cx);
            plans.pick(Some(kuvo::plans::page::Choice::Plan("max".into())), cx);
        });
    }
}
/// Medium picked, then Continue to Payment: signing in first, or the wait while checkout is open.
fn p1b_buy(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_plans(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| {
            plans.pick(Some(kuvo::plans::page::Choice::Plan("pro".into())), cx);
            plans.go_on(cx);
        });
    }
}
/// The card declined, read as the wait checks again.
fn p1b_declined(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_buy(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| plans.check_now(cx));
    }
}
/// A checkout cancelled here, its page still open in the browser.
fn p1b_let_go(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_buy(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| plans.close(cx));
    }
}
fn p1_add_computer(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    workspace.show_in_computers("add", window, cx);
}
/// Change Plan from ci-runner's page: Large picked.
fn p1b_change(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    workspace.show_in_computers("plans:sub_ci-runner", window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| plans.pick(Some(kuvo::plans::page::Choice::Plan("max".into())), cx));
    }
}
/// One of three sandboxes bought together: its page, Cancel Sandbox… asked there, and Change Plan.
fn p1_several_page(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    pick(workspace, Area::Settings, "computer:key_sb_builder-2", window, cx);
}
fn p1_several_cancel(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1_several_page(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.press_menu("action-cancel-sandbox", cx));
    }
}
fn p1_several_change(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    workspace.show_in_computers("plans:sub_builder-1", window, cx);
}
/// A sandbox's own size billed yearly instead of monthly.
fn p1_change_billing(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    workspace.show_in_computers("plans:sub_ci-runner", window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| plans.set_billing(kuvo_box::plans::Billing::Yearly, cx));
    }
}
/// Plans while sales are paused, signed in, having asked to be told when they're on sale.
fn p1_paused_waitlisted(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_plans(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| plans.join_waitlist("pro".into(), cx));
    }
}
fn p1_account(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    settings(workspace, "yours/account", window, cx);
}
fn p1_card(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    account_read(workspace, cx);
    workspace.show_area(Area::Bots, window, cx);
}

/// Plans at a standard desktop height.
const fn buy_screen(slug: &'static str, narrow: bool, panel: Panel) -> Screen {
    let (width, height) = (if narrow { 1000. } else { 1280. }, 900.);
    Screen { slug, width, height, session: None, typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: Some(panel) }
}

fn buy_plans<const YEARLY: bool, const COUNT: u32>(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_plans(workspace, window, cx);
    plans_view(workspace, cx).expect("Plans").update(cx, |plans, cx| {
        if YEARLY {
            plans.set_billing(kuvo_box::plans::Billing::Yearly, cx);
        }
        for id in ["starter", "pro", "max"] {
            plans.set_count(id, COUNT, cx);
        }
    });
}

/// Yearly, three Medium counted.
fn c4_yearly_three(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    p1b_plans(workspace, window, cx);
    if let Some(plans) = plans_view(workspace, cx) {
        plans.update(cx, |plans, cx| {
            plans.set_billing(kuvo_box::plans::Billing::Yearly, cx);
            plans.set_count("pro", 3, cx);
        });
    }
}

/// Computers' page, as the window shows it.
fn computers_page(workspace: &Workspace, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::computers::ComputersView>> {
    workspace.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned())
}
fn computer_rename(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computers(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.show_rename("key_devbox", cx));
    }
}
fn computer_rename_taken(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computer_rename(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        if let Some(field) = page.read(cx).rename_field() {
            field.update(cx, |field, cx| field.set_text("studio", cx));
        }
        // (Once it's typed: typing takes back what was said of the name before.)
        cx.defer(move |cx| page.update(cx, |page, cx| page.save_rename(cx)));
    }
}
fn computer_remove(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computers(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.show_removal("key_devbox", false, cx));
    }
}
fn computer_remove_away(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    pick(workspace, Area::Settings, "computer:key_more_2", window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.show_removal("key_more_2", true, cx));
    }
}
/// Remove Kuvo (#5111) from devbox, its sheet as devbox's box describes it: keeping picked first.
fn remove_kuvo_choose(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computers(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.show_removal("key_devbox", false, cx));
    }
}
fn remove_kuvo_pick(workspace: &mut Workspace, choice: &str, discard: bool, cx: &mut Context<Workspace>) {
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.pick_removal(choice, discard, cx));
    }
}
fn remove_kuvo_keep(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_choose(workspace, window, cx);
    remove_kuvo_pick(workspace, "keep", false, cx);
}
fn remove_kuvo_all(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_choose(workspace, window, cx);
    remove_kuvo_pick(workspace, "all", false, cx);
}
/// devbox with uncommitted work in two worktrees: Delete everything picked, its box not ticked yet.
fn remove_kuvo_dirty(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_all(workspace, window, cx);
}
fn remove_kuvo_dirty_ticked(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_choose(workspace, window, cx);
    remove_kuvo_pick(workspace, "all", true, cx);
}
/// This Mac, the main computer: the main role moves first.
fn remove_kuvo_main(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computer_this(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.show_removal("key_stand_in", false, cx));
    }
}
/// A machine that's away: Unlink Now, its files left alone.
fn remove_kuvo_away(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computer_remove_away(workspace, window, cx);
}
fn remove_kuvo_removing(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_keep(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.press_sheet(cx));
    }
}
/// The only computer: its page, with Remove Kuvo at its foot, and what it asks.
fn remove_kuvo_page(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computer_this(workspace, window, cx);
}
fn remove_kuvo_only(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_main(workspace, window, cx);
}
fn remove_kuvo_only_all(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_only(workspace, window, cx);
    remove_kuvo_pick(workspace, "all", false, cx);
}
fn remove_kuvo_done_keep(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_only(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.removal_finished(kuvo::remove_kuvo::Ended::Whole, cx));
    }
}
/// All done but the app, which couldn't be moved to the Trash.
fn remove_kuvo_app_stays(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_only(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        let line = "Your sessions and bots stay in ~/.kuvo-code. The app couldn’t be moved to the Trash: drag it there from Applications to finish.";
        page.update(cx, |page, cx| page.removal_finished(kuvo::remove_kuvo::Ended::Left(line.into()), cx));
    }
}
/// This Mac done, with everything deleted.
fn remove_kuvo_done(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_main(workspace, window, cx);
    remove_kuvo_pick(workspace, "all", false, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| {
            page.press_sheet(cx);
            page.removal_finished(kuvo::remove_kuvo::Ended::Whole, cx);
        });
    }
}
fn remove_kuvo_done_devbox(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    remove_kuvo_removing(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.removal_finished(kuvo::remove_kuvo::Ended::Whole, cx));
    }
}
/// devbox removed and wiped: what the box said, over all your computers.
fn computers_removed(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computer_remove(workspace, window, cx);
    if let Some(page) = computers_page(workspace, cx) {
        page.update(cx, |page, cx| page.go_now(true, cx));
    }
    workspace.read_at_once(cx);
}
fn computer_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    computer_away(workspace, window, cx);
    workspace.toggle_sidebar(window, cx);
}

fn usage(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_setting(&kuvo::settings::box_key("", "usage"), window, cx);
}

/// Settings' view, on `section`.
fn settings(workspace: &mut Workspace, section: &str, window: &mut Window, cx: &mut Context<Workspace>) -> gpui::Entity<SettingsView> {
    workspace.show_setting(section, window, cx);
    // (Your own in Settings; a computer's under Computers › that computer.)
    workspace.area_view(workspace.area()).and_then(|view| view.read(cx).settings().cloned()).expect("Settings")
}

fn yours(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "yours/general", window, cx);
}
/// General, with the editors a Mac might have.
fn yours_general(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "yours/general", window, cx);
    let editors = [("com.microsoft.VSCode", "Visual Studio Code"), ("dev.zed.Zed", "Zed"), ("com.apple.TextEdit", "TextEdit")].map(|(id, name)| kuvo::yours::editors::Editor { id: id.into(), name: name.into() }).to_vec();
    view.update(cx, |view, cx| view.set_editors(editors, cx));
}
fn yours_notifications(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "yours/notifications", window, cx);
}
/// The sign-up form, opened to read, with TextEdit picked (on every Mac). (Kept only while the
/// shots run; the screens after it don't open files.)
fn file_open_in(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    kuvo::yours::change(kuvo::yours::Change::Editor(Some("com.apple.TextEdit".into())), cx);
    file(workspace, window, cx);
}
/// One of your own sections that isn't in the desktop app yet.
fn yours_later(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "yours/voice", window, cx);
}


/// Settings (#5111): each topic and each of a computer's tabs, or a search.
macro_rules! settings_shot {
    ($name:ident, $place:literal, $query:literal) => {
        fn $name(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
            let view = settings(w, $place, window, cx);
            if !$query.is_empty() {
                view.update(cx, |view, cx| view.search_field().clone().update(cx, |field, cx| field.set_text($query, cx)));
            }
        }
    };
}
// (#5285) One search for all: your own topics, This Mac's and devbox's tabs, and the computers
// that couldn't be asked; and one that finds nothing.
settings_shot!(settings1201_search_all, "box//permissions", "sign");
settings_shot!(settings1201_search_none, "box//permissions", "zzzz");
settings_shot!(settings1129_general, "yours/general", "");
settings_shot!(settings1129_notifications, "yours/notifications", "");
settings_shot!(settings1129_agents, "yours/agents", "");
settings_shot!(settings1129_this_mac_overview, "box//overview", "");
settings_shot!(settings1129_this_mac_permissions, "box//permissions", "");
settings_shot!(settings1129_this_mac_projects, "box//projects", "");
/// The folder chooser of This Mac's Worktree folder, in ~/Projects, with New Folder… open and a
/// name being typed.
fn settings_folder_new(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "box//storage", window, cx);
    let Some(row) = w.client().settings_page("storage").ok().and_then(|page| page.row("worktrees-folder").cloned()) else { return };
    let Some(words) = row.folder.clone() else { return };
    view.update(cx, |view, cx| {
        view.act(kuvo::settings::Act::Folder { at: kuvo::settings::At::of("storage", &row), words }, cx);
        view.browse_folder(format!("{}/Projects", kuvo::stand_in::HOME), cx);
        view.open_new_folder(cx);
    });
    if let Some(field) = view.read(cx).new_folder_field().cloned() {
        field.update(cx, |field, cx| field.set_text("trees", cx));
    }
}
settings_shot!(settings1129_this_mac_vault, "box//vault", "");
settings_shot!(settings5799_vault, "box//vault", "");
settings_shot!(settings1129_this_mac_storage, "box//storage", "");
settings_shot!(settings1129_this_mac_advanced, "box//advanced", "");
/// Advanced just after Copy Diagnostics: its button says Copied, with a check (#5111).
fn settings_devbox_logs(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "box/key_devbox/advanced", window, cx);
    let page = w.client().peer("key_devbox").expect("devbox").settings_page("advanced").expect("Advanced");
    let (row, show) = page.action("logs-folder", "show").expect("Show Logs");
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Do {
        at: kuvo::settings::At::of("advanced", row), action: show.id.clone(), confirm: None, asked: false,
    }, cx));
}
fn settings1205_advanced_copied(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "box//advanced", window, cx);
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Copy(kuvo::stand_in::settings::DIAGNOSTICS.into()), cx));
}
settings_shot!(settings1129_devbox_overview, "box/key_devbox/overview", "");
settings_shot!(stale994_devbox, "box/key_devbox/permissions", "");
settings_shot!(stale994_never, "box/key_studio/permissions", "");
settings_shot!(settings1129_search_sleep, "box//overview", "sleep");
settings_shot!(remove_kuvo_search, "box//overview", "uninstall");

/// The bell over `w`'s box, hearing these rows, newest first, as that box words them.
fn bell_listing(w: &mut Workspace, cx: &mut Context<Workspace>, rows: Vec<serde_json::Value>) -> gpui::Entity<kuvo::notifications::Notifier> {
    use kuvo::notifications::{Effects, Notifier, Shared};
    let client = w.client().clone();
    let notifier = cx.new(|cx| {
        let mut notifier = Notifier::new(Effects::none(), cx);
        let reach = client.clone();
        notifier.reach_with(move |_| Some(reach.clone()));
        notifier
    });
    cx.set_global(Shared(notifier.clone()));
    let told = serde_json::from_value::<kuvo_box::notices::SetupTold>(serde_json::json!({
        "origins": [{ "computer": { "id": "here", "name": "This Mac" }, "telling": true, "away": false }],
        "notices": [],
        "bellCount": rows.len(),
        "unseenCount": rows.iter().filter(|row| row["seen"] == false).count(),
        "clearable": rows.iter().filter(|row| row["progress"]["state"] != "updating").count(),
        "bell": rows,
    })).expect("told");
    notifier.update(cx, |notifier, cx| notifier.take_setup(told, client, cx));
    notifier
}

/// An agent's update in the bell on a computer (its key and name), as its box words it in `state`.
fn bell_update(id: &str, title: &str, (service, provider): (&str, &str), (key, name): (&str, &str), state: &str) -> serde_json::Value {
    let mut row = serde_json::json!({ "id": id, "at": 1, "atWords": "2m ago", "computer": key, "computerName": name, "title": title, "detail": name, "seen": false, "service": service, "provider": provider });
    match state {
        "updating" => row["progress"] = serde_json::json!({ "state": state, "title": "Updating…" }),
        "updated" => row["progress"] = serde_json::json!({ "state": state, "title": "Updated" }),
        _ => row["action"] = serde_json::json!({ "id": "update", "title": if state == "failed" { "Try Again" } else { "Update" }, "primary": false, "busy": "Updating…", "again": "Try Again" }),
    }
    if state == "failed" {
        row["detail"] = format!("{name} · The update could not be installed. Look in Settings › Updates.").into();
    }
    row
}

/// The title bar's bell, with what needs you in it.
fn settings1130_bell(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_listing(w, cx, vec![serde_json::json!({ "id": "ntc_2", "at": 2, "atWords": "just now", "computer": "here", "session": "ses_recipes", "title": "Fix the flaky test · kuvo-ai", "detail": "May it run npm install?", "seen": false,
        "action": { "id": "open", "title": "Open" } })]);
    w.toggle_notifications(cx);
}

/// The bell holds notices, not messages (#5307): an agent's update listed; a session's finish and
/// a bot's report, told just as it, are notifications only.
fn bell1201_notices(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_listing(w, cx, vec![bell_update("ntc_2", "Codex 0.60 is available", ("codex", "codex-cli"), ("here", "This Mac"), "available")]);
    w.toggle_notifications(cx);
}

/// The bell with two coding agents' updates (#5322): Claude Code's out, with Update; Codex's done
/// on its own.
fn bell1202_agents(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_with_agents_updates(w, cx);
    w.toggle_notifications(cx);
}

/// The same, with Claude Code's update under way from the bell.
fn bell1202_updating(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    let notifier = bell_with_agents_updates(w, cx);
    notifier.update(cx, |notifier, cx| notifier.update_in_kuvo("ntc_out", cx));
    w.toggle_notifications(cx);
}

/// The bell with Claude Code's update waiting on devbox (#5176): told before the app was there, and
/// named with its computer.
fn bell5344_update_named(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_listing(w, cx, vec![bell_update("ntc_update_key_devbox_claude-available-2.4.2", "Claude Code 2.4.2 is available", ("claude", "claude-code"), ("key_devbox", "devbox"), "available")]);
    w.toggle_notifications(cx);
}

/// The bell a box keeps, opened: agents' updates on three computers, each with its Update,
/// the rows lined up under the heading, and Clear All.
fn bell5382_kept(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    let (devbox, studio, here) = (("key_devbox", "devbox"), ("key_studio", "studio"), ("here", "This Mac"));
    let (claude, codex, antigravity) = (("claude", "claude-code"), ("codex", "codex-cli"), ("antigravity", "antigravity"));
    bell_listing(w, cx, vec![
        bell_update("ntc_6", "Claude Code 2.1.333 is available", claude, here, "available"),
        bell_update("ntc_5", "Codex 0.172.0 is available", codex, here, "available"),
        bell_update("ntc_4", "Claude Code 2.1.333 is available", claude, studio, "available"),
        bell_update("ntc_3", "Claude Code 2.1.333 is available", claude, devbox, "available"),
        bell_update("ntc_2", "Codex 0.172.0 is available", codex, devbox, "available"),
        bell_update("ntc_1", "Antigravity 1.0.97 is available", antigravity, studio, "available"),
    ]);
    w.toggle_notifications(cx);
}

/// Agents' updates on three computers in each state their boxes say (#5534): one updated, one
/// under way, one that couldn't, one out. None is ever without its state, each names its computer.
fn bell5534_states(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    let (hetzner, mini, here) = (("key_hetzner", "hetzner"), ("key_mini", "mini-local"), ("here", "This Mac"));
    let (claude, codex) = (("claude", "claude-code"), ("codex", "codex-cli"));
    bell_listing(w, cx, vec![
        bell_update("ntc_4", "Codex updated to 0.174.0", codex, hetzner, "updated"),
        bell_update("ntc_3", "Claude Code 2.1.336 is available", claude, hetzner, "updating"),
        bell_update("ntc_2", "Claude Code 2.1.336 is available", claude, mini, "failed"),
        bell_update("ntc_1", "Codex 0.174.0 is available", codex, here, "available"),
    ]);
    w.toggle_notifications(cx);
}

/// The bell with Scout's request for a Vault item on hetzner beside a session's permission here,
/// each row as its box words it (the notice and the row a box gives); `answered`: Scout's
/// answered on another computer, gone.
fn bell_vault(w: &mut Workspace, cx: &mut Context<Workspace>, answered: bool) {
    bell_asks(w, cx, if answered { &["permission"] } else { &["vault", "permission"] });
}
/// An offer nobody's work depends on, above a permission that waits.
fn bell_offer(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_asks(w, cx, &["offer", "permission"]);
}
fn bell_asks(w: &mut Workspace, cx: &mut Context<Workspace>, asks: &[&str]) {
    use kuvo::notifications::{Effects, Notifier, Shared};
    let client = w.client().clone();
    let notifier = cx.new(|cx| {
        let mut notifier = Notifier::new(Effects::none(), cx);
        let reach = client.clone();
        notifier.reach_with(move |_| Some(reach.clone()));
        notifier
    });
    cx.set_global(Shared(notifier.clone()));
    let open = serde_json::json!({ "id": "open", "title": "Open" });
    let vault = (
        serde_json::json!({ "id": "ntc_vault", "at": 2, "computer": { "id": "key_hetzner", "name": "hetzner" }, "notice": { "title": "Scout", "body": "Scout needs the staging deploy token: deploy the release to staging.", "category": "question", "thread": "ses_scout", "data": { "session": "ses_scout", "request": "q_staging", "always": "0", "answerable": "0", "analyticsKind": "ask" } } }),
        serde_json::json!({ "id": "ntc_vault", "at": 2, "computer": "key_hetzner", "session": "ses_scout", "title": "Scout", "detail": "Scout needs the staging deploy token: deploy the release to staging.", "seen": false, "action": open }),
    );
    let permission = (
        serde_json::json!({ "id": "ntc_perm", "at": 1, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Rate limits per API key", "subtitle": "API", "body": "May it run npm install?", "category": "permission", "thread": "ses_limits", "data": { "session": "ses_limits", "request": "per_1", "analyticsKind": "ask" } } }),
        serde_json::json!({ "id": "ntc_perm", "at": 1, "computer": "here", "session": "ses_limits", "title": "Rate limits per API key · API", "detail": "May it run npm install?", "seen": false, "action": open }),
    );
    let offer = (
        serde_json::json!({ "id": "ntc_offer", "at": 2, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Dark mode for settings", "body": "Add the skill Release checklist?", "category": "permission", "thread": "ses_dark", "data": { "session": "ses_dark", "request": "prp_release", "quiet": "1", "analyticsKind": "ask" } } }),
        serde_json::json!({ "id": "ntc_offer", "at": 2, "computer": "here", "session": "ses_dark", "title": "Dark mode for settings", "detail": "Add the skill Release checklist?", "seen": false, "action": open }),
    );
    let rows: Vec<_> = asks.iter().map(|ask| match *ask { "vault" => vault.clone(), "offer" => offer.clone(), _ => permission.clone() }).collect();
    let told = serde_json::from_value::<kuvo_box::notices::SetupTold>(serde_json::json!({
        "origins": [
            { "computer": { "id": "here", "name": "This Mac" }, "telling": true, "away": false },
            { "computer": { "id": "key_hetzner", "name": "hetzner" }, "telling": true, "away": false },
        ],
        "notices": rows.iter().map(|(notice, _)| notice.clone()).rev().collect::<Vec<_>>(),
        "bell": rows.iter().map(|(_, row)| row.clone()).collect::<Vec<_>>(),
        "bellCount": rows.len(),
        "unseenCount": rows.len(),
    })).expect("told");
    notifier.update(cx, |notifier, cx| notifier.take_setup(told, client, cx));
    w.toggle_notifications(cx);
}
/// The bell a box words: an ask, an update at work, three that can be started (with Update All),
/// one finished and a limit's warning, each with when it came; `cleared`: after Clear All, the ask
/// and the update at work left.
fn bell_worded(w: &mut Workspace, cx: &mut Context<Workspace>, cleared: bool) {
    use kuvo::notifications::{Effects, Notifier, Shared};
    let client = w.client().clone();
    let notifier = cx.new(|cx| {
        let mut notifier = Notifier::new(Effects::none(), cx);
        let reach = client.clone();
        notifier.reach_with(move |_| Some(reach.clone()));
        notifier
    });
    cx.set_global(Shared(notifier.clone()));
    let update = serde_json::json!({ "id": "update", "title": "Update", "primary": false, "busy": "Updating…", "again": "Try Again" });
    let row = |id: &str, computer: &str, name: Option<&str>, (title, detail, at): (&str, &str, &str), service: Option<(&str, &str)>, end: (&str, serde_json::Value), seen: bool| {
        let mut row = serde_json::json!({ "id": id, "at": 1, "computer": computer, "title": title, "detail": detail, "atWords": at, "seen": seen });
        row[end.0] = end.1;
        if let Some(name) = name { row["computerName"] = name.into(); }
        if let Some((service, provider)) = service { row["service"] = service.into(); row["provider"] = provider.into(); }
        row
    };
    let open = ("action", serde_json::json!({ "id": "open", "title": "Open" }));
    let ask = row("ntc_ask", "here", None, ("Rate limits per API key · API", "May it run npm install?", "just now"), None, open.clone(), false);
    let work = row("ntc_work", "key_hetzner", Some("hetzner"), ("Codex 0.175.0 is available", "hetzner", "2m ago"), Some(("codex", "codex-cli")), ("progress", serde_json::json!({ "state": "updating", "title": "Updating…" })), false);
    let rows = if cleared { vec![ask, work] } else { vec![
        ask,
        work,
        row("ntc_up1", "key_mini", Some("mini-local"), ("OpenCode 2.5.0 is available", "mini-local", "13m ago"), Some(("opencode", "opencode-agent")), ("action", update.clone()), false),
        row("ntc_up2", "key_lokum", Some("lokum"), ("Codex 0.175.0 is available", "lokum", "1h ago"), Some(("codex", "codex-cli")), ("action", update.clone()), true),
        row("ntc_up3", "here", Some("This Mac"), ("Claude Code 2.1.340 is available", "This Mac", "3h ago"), Some(("claude", "claude-code")), ("action", update), true),
        row("ntc_done", "key_mbp", Some("Serhat MacBook Pro"), ("Antigravity updated to 1.0.106", "Serhat MacBook Pro", "16h ago"), Some(("antigravity", "antigravity")), ("progress", serde_json::json!({ "state": "updated", "title": "Updated" })), true),
        row("ntc_usage", "here", None, ("Claude Code is at 90% of its weekly limit", "It resets Monday at 09:00.", "2d ago"), Some(("claude", "claude-code")), open, true),
    ] };
    let mut told = serde_json::json!({
        "origins": [{ "computer": { "id": "here", "name": "This Mac" }, "telling": true, "away": false }],
        "notices": [],
        "bellCount": rows.len(),
        "unseenCount": rows.iter().filter(|row| row["seen"] == false).count(),
        "clearable": rows.len() - 2,
        "bell": rows,
    });
    if !cleared {
        told["updateAll"] = serde_json::json!({ "title": "3 updates available", "detail": "On mini-local, lokum and This Mac", "button": "Update All", "ids": ["ntc_up1", "ntc_up2", "ntc_up3"] });
    }
    let told = serde_json::from_value::<kuvo_box::notices::SetupTold>(told).expect("told");
    notifier.update(cx, |notifier, cx| notifier.take_setup(told, client, cx));
    w.toggle_notifications(cx);
}
fn bell_times_update_all(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_worded(w, cx, false);
}
fn bell_after_clear_all(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_worded(w, cx, true);
}
/// The morning after: a bot's request from the night, hours old, still in the bell with when it
/// came; the rest already cleared.
fn bell_night_request(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    use kuvo::notifications::{Effects, Notifier, Shared};
    let client = w.client().clone();
    let notifier = cx.new(|cx| Notifier::new(Effects::none(), cx));
    cx.set_global(Shared(notifier.clone()));
    let open = serde_json::json!({ "id": "open", "title": "Open" });
    let told = serde_json::from_value::<kuvo_box::notices::SetupTold>(serde_json::json!({
        "origins": [
            { "computer": { "id": "here", "name": "This Mac" }, "telling": true, "away": false },
            { "computer": { "id": "key_hetzner", "name": "hetzner" }, "telling": true, "away": false },
        ],
        "notices": [
            { "id": "ntc_night", "at": 1, "computer": { "id": "key_hetzner", "name": "hetzner" }, "notice": { "title": "Scout", "body": "Scout needs the staging deploy token: deploy the release to staging.", "category": "question", "thread": "ses_scout", "data": { "session": "ses_scout", "request": "q_staging" } } },
            { "id": "ntc_perm", "at": 2, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Rate limits per API key", "subtitle": "API", "body": "May it run npm install?", "category": "permission", "thread": "ses_limits", "data": { "session": "ses_limits", "request": "per_1" } } },
        ],
        "bell": [
            { "id": "ntc_perm", "at": 2, "computer": "here", "session": "ses_limits", "title": "Rate limits per API key · API", "detail": "May it run npm install?", "atWords": "3h ago", "seen": true, "action": open },
            { "id": "ntc_night", "at": 1, "computer": "key_hetzner", "session": "ses_scout", "title": "Scout", "detail": "Scout needs the staging deploy token: deploy the release to staging.", "atWords": "7h ago", "seen": true, "action": open },
        ],
        "bellCount": 2,
        "unseenCount": 0,
        "clearable": 0,
    })).expect("told");
    notifier.update(cx, |notifier, cx| notifier.take_setup(told, client, cx));
    w.toggle_notifications(cx);
}
fn bell_vault_ask(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_vault(w, cx, false);
}
fn bell_vault_answered(w: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    bell_vault(w, cx, true);
}

/// Mira's conversation on a computer where Claude Code isn't signed in (#5533): its chip says so.
fn chip5533_unavailable(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    if let Some((_, view)) = workspace.bot_chat() {
        view.read(cx).composer().clone().update(cx, |composer, cx| composer.read_at_once(cx));
    }
}

/// The same, its picker open: where its models would be, one line naming the agent and the
/// computer, with Sign In (#5579).
fn chip5533_picker(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    chip5533_unavailable(workspace, window, cx);
    if let Some((_, view)) = workspace.bot_chat() {
        view.read(cx).composer().clone().update(cx, |composer, cx| composer.open_model_picker(window, cx));
    }
}

/// Mira woken twice by a session still working. Each turn has its own reply without a note between them.
fn wake5532_replies(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
}

/// A note written again in its place (#5261).
fn queue5261_note_editing(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item_activity(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::EditNote("wqi_231-note-2".into()), cx));
}

/// Deleting a note, asked first (#5261).
fn queue5261_note_delete(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    queue_item_activity(workspace, window, cx);
    queue_page(workspace, cx).update(cx, |page, cx| page.act(QueueAct::DeleteNote("wqi_231-note-2".into()), cx));
}

/// Unread conversations out of sight (#5386): Billing and Chats folded, each with its mark, and
/// Website's oldest past its first six, marked on Show all.
fn sidebar5386_unread_hidden(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_project("key_devbox:/home/sam/billing", cx);
    workspace.toggle_project(kuvo::sidebar::CHATS, cx);
}

fn bell_with_agents_updates(w: &mut Workspace, cx: &mut Context<Workspace>) -> gpui::Entity<kuvo::notifications::Notifier> {
    bell_listing(w, cx, vec![
        bell_update("ntc_out", "Claude Code 2.4.2 is available", ("claude", "claude-code"), ("here", "This Mac"), "available"),
        bell_update("ntc_itself", "Codex updated to 0.60.0", ("codex", "codex-cli"), ("here", "This Mac"), "updated"),
    ])
}

fn row_archived(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { settings(w, "archived", window, cx); }
fn agents_list(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { settings(w, "agents", window, cx); }
/// An agent's form, opened from its row (`row`, `action`), with `name` typed into New Agent's.
fn agents_form(w: &mut Workspace, row: &str, action: &str, name: Option<&str>, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "agents", window, cx);
    let Some(at) = w.client().settings_page("agents").ok().and_then(|page| page.row(row).cloned()) else { return };
    let Some(form) = at.actions.iter().chain(at.add.iter()).find(|each| each.id == action).and_then(|each| each.form.clone()) else { return };
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("agents", &at), action: action.into(), form: form.into() }, cx));
    if let (Some(name), Some(sheet)) = (name, view.read(cx).form().cloned()) {
        sheet.update(cx, |sheet, cx| sheet.set_text("name", name, cx));
    }
}
fn agents_edit(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { agents_form(w, "agent-reviewer", "edit", None, window, cx); }
fn agents_new(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { agents_form(w, "agents", "add", Some("Bug Hunter"), window, cx); }
fn vault_topic_detail(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    if let Ok(page)=w.client().settings_page("vault")
        && let Some(row)=page.row("items").and_then(|list|list.items.iter().find(|item|item.id=="item-v_stripe0001" && item.actions.iter().any(|a|a.why_not().is_some())).or_else(||list.items.iter().find(|item|item.title=="GitHub")).or(list.items.first())) {
        view.update(cx,|view,cx|view.act(kuvo::settings::Act::Expand(format!("row-{}",row.id)),cx));
    }
}
fn vault_list(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { settings(w, "vault", window, cx); }
/// Rebuild pressed on a damaged Vault: its question, or (`asked`) gone ahead with.
fn vault_rebuild(w: &mut Workspace, asked: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    let row = w.client().settings_page("vault").expect("the Vault").row("vault-damaged").cloned().expect("damaged");
    let at = kuvo::settings::At::of("vault", &row);
    let action = row.actions.first().expect("Rebuild");
    let act = kuvo::settings::Act::Do { at, action: action.id.clone(), confirm: action.confirm.clone(), asked };
    view.update(cx, |view, cx| view.act(act, cx));
}
/// One of the vault's items' sheets, by its action, for the item called `title`.
fn vault_sheet(w: &mut Workspace, title: &str, action: &str, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::settings::form::FormSheet>> {
    let view = settings(w, "vault", window, cx);
    let page = w.client().settings_page("vault").ok()?;
    let row = ["items", "ssh-keys"].iter().filter_map(|list| page.row(list)).flat_map(|list| list.items.iter()).find(|item| item.title == title)?.clone();
    let form = row.actions.iter().find(|each| each.id == action)?.form.clone()?;
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", &row), action: action.into(), form: form.into() }, cx));
    view.read(cx).form().cloned()
}
fn vault_item(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_sheet(w, "GitHub", "edit", window, cx); }
/// GitHub's sheet, its username and password typed in, saved after GitHub was renamed and its
/// username changed on another computer meanwhile: read again, what was typed kept, the line
/// saying what changed, and Save on again (#5844).
fn vault_edit_collided(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(form) = vault_sheet(w, "GitHub", "edit", window, cx) else { return };
    form.update(cx, |form, cx| {
        form.set_text("username", "sam@acme.dev", cx);
        form.set_text("password", "made-up-password", cx);
    });
    let client = w.client().clone();
    if let Ok(page) = client.settings_page("vault")
        && let Some((row, edit)) = page.rows().find(|row| row.title == "GitHub").and_then(|row| Some((row, row.find_action("edit")?)))
    {
        let was = edit.form.as_ref().and_then(|form| form.revision.clone()).unwrap_or_else(|| row.revision.clone());
        let elsewhere = serde_json::json!({ "name": "GitHub (Work)", "username": "octo@acme.dev" });
        let _ = client.setting_form_at("vault", &row.id, &was, "edit", elsewhere.as_object().expect("values"));
    }
    form.update(cx, |form, cx| form.submit(cx));
}
/// GitHub's sheet with its password's Show pressed, the system's check answering `answer` (a
/// stand-in: no prompt here).
fn vault2_show(w: &mut Workspace, answer: kuvo::confirm_you::Answer, window: &mut Window, cx: &mut Context<Workspace>) {
    cx.set_global(kuvo::confirm_you::SeeValues::new(move |_: &str| answer, std::time::Instant::now));
    if let Some(form) = vault_sheet(w, "GitHub", "edit", window, cx) {
        form.update(cx, |form, cx| form.show_or_hide("password", cx));
    }
}
fn vault2_show_before(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_sheet(w, "GitHub", "edit", window, cx); }
fn vault2_show_cancelled(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault2_show(w, kuvo::confirm_you::Answer::No, window, cx); }
fn vault2_show_cant_ask(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault2_show(w, kuvo::confirm_you::Answer::CantAsk, window, cx); }
fn vault2_show_shown(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault2_show(w, kuvo::confirm_you::Answer::Yes, window, cx); }
/// Stripe's sign-in, held only on hetzner, being edited from here (#5646).
fn vault_held_edit(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_sheet(w, "Stripe", "edit", window, cx); }
/// The same, saved while hetzner isn't answering: refused in the box's words, nothing changed.
fn vault_held_unanswered(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(form) = vault_sheet(w, "Stripe", "edit", window, cx) {
        form.update(cx, |form, cx| form.submit(cx));
    }
}
/// Stripe's row while hetzner, which holds it, is away.
fn vault_held_row(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    let place = view.read(cx).place();
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Found { place, row: Some("row-item-v_stripe0001".into()) }, cx));
}
/// An SSH key's sheet: its public key in type, with Copy.
fn vault_public_key(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_sheet(w, "GitHub Deploy Key", "edit", window, cx); }
/// Integration Tokens, scrolled to.
fn vault_tokens(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    let place = view.read(cx).place();
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Found { place, row: Some("row-integration-github-here-key".into()) }, cx));
}
/// A token's row in the Vault pressed: its integration's sheet in Integrations.
fn vault_tokens_open(w: &mut Workspace, app: &str, computer: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Integration { id: app.into(), computer: Some(computer.into()) }, cx));
}
fn vault_tokens_open_github(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_tokens_open(w, "github", "hetzner-key", window, cx); }
fn vault_tokens_open_sentry(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_tokens_open(w, "sentry", "lokum-key", window, cx); }
/// A token's row pressed: its own sheet over the Vault, scrolled to the row.
fn vault_token_sheet(w: &mut Workspace, row: &str, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::settings::form::FormSheet>> {
    let view = settings(w, "vault", window, cx);
    let row = w.client().settings_page("vault").ok()?.row(row)?.clone();
    let place = view.read(cx).place();
    view.update(cx, |view, cx| {
        view.act(kuvo::settings::Act::Found { place, row: Some(format!("row-{}", row.id)) }, cx);
        let Some(form) = row.actions.first().and_then(|action| action.form.clone()) else { return };
        view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", &row), action: "show".into(), form: form.into() }, cx);
    });
    view.read(cx).form().cloned()
}
fn vault_token(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_token_sheet(w, "integration-github-here-key", window, cx); }
/// Show pressed, the system's check answered by a stand-in (no prompt here).
fn vault_token_shown(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    cx.set_global(kuvo::confirm_you::SeeValues::new(|_: &str| kuvo::confirm_you::Answer::Yes, std::time::Instant::now));
    if let Some(form) = vault_token_sheet(w, "integration-github-here-key", window, cx) {
        form.update(cx, |form, cx| form.show_or_hide("token", cx));
    }
}
fn vault_token_elsewhere(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_token_sheet(w, "integration-github-hetzner-key", window, cx); }
fn vault_token_sign_in(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_token_sheet(w, "integration-linear-here-key", window, cx); }
/// The same integration's sheet opened from Integrations (its row's button), as it always was.
fn vault_tokens_open_from_integrations(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    w.marketplace().update(cx, |view, cx| view.open_integration("github", None, window, cx));
    w.show_area(kuvo::area::Area::Marketplace, window, cx);
}
/// A thousand sign-ins, searched by a username.
fn vault_search(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    view.update(cx, |view, cx| view.filter_list("row-items", "user12", cx));
}
/// Add SSH Key: a key pasted (`key`: with a passphrase, or one that's fine), or one to be made.
fn vault_ssh(w: &mut Workspace, key: Option<&str>, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    let Some(row) = w.client().settings_page("vault").ok().and_then(|page| page.row("ssh-keys").cloned()) else { return };
    let Some(add) = row.add.clone() else { return };
    let form = add.form.clone().expect("a form");
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", &row), action: add.id.clone(), form: form.into() }, cx));
    if let Some(sheet) = view.read(cx).form().cloned() {
        sheet.update(cx, |sheet, cx| {
            sheet.set_text("name", "GitHub Deploy Key", cx);
            match key {
                Some(key) => sheet.set_text("private_key", key, cx),
                None => sheet.pick("keySource", serde_json::json!("generate"), cx),
            }
        });
    }
}
const SHOT_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACB6t053RmG/JtZCdqelnGa+0MuzhHQvX1GtDb+S5tAAAAJhR5mVmUeZl\nZgAAAAtzc2gtZWQyNTUxOQAAACB6t053RmG/JtZCdqelnGa+0MuzhHQvX1GtDb+S5t\n-----END OPENSSH PRIVATE KEY-----";
fn vault_ssh_refused(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_ssh(w, Some(&SHOT_KEY.replace("AAAABG5vbmUAAAAEbm9uZQ", "AAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0aes256-ctr")), window, cx); }
fn vault_ssh_ok(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_ssh(w, Some(SHOT_KEY), window, cx); }
fn vault_ssh_make(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_ssh(w, None, window, cx); }
/// Bring Over…: the Keychain explained before anything starts.
fn vault_import_explain(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::OldSignIns(kuvo::settings::OldSignIns::Start { asked: false }), cx));
}
/// Why some of them stayed in the Keychain.
fn vault_import_why(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::OldSignIns(kuvo::settings::OldSignIns::Why), cx));
}
fn vault_who(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { vault_sheet(w, "GitHub", "who", window, cx); }
/// Add Item, a sign-in typed into, its password too short so far.
fn vault_add(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "vault", window, cx);
    let Some(row) = w.client().settings_page("vault").ok().and_then(|page| page.row("items").cloned()) else { return };
    let Some(add) = row.add.clone() else { return };
    let form = add.form.clone().expect("a form");
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", &row), action: add.id.clone(), form: form.into() }, cx));
    if let Some(sheet) = view.read(cx).form().cloned() {
        sheet.update(cx, |sheet, cx| {
            sheet.set_text("name", "Linear", cx);
            sheet.set_text("site", "linear.app", cx);
            sheet.set_text("username", "me@example.com", cx);
            sheet.set_text("password", "abc", cx);
        });
    }
}
/// The Vault page's form for `action` on `row` (Add…'s kinds among them), opened as a click would.
fn vault6_form(w: &mut Workspace, row: &str, action: &str, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::settings::form::FormSheet>> {
    let view = settings(w, "vault", window, cx);
    let row = w.client().settings_page("vault").ok()?.row(row)?.clone();
    let found = row.actions.iter().chain(&row.add).chain(row.add.iter().flat_map(|add| &add.menu)).chain(&row.empty_actions).find(|each| each.id == action)?.clone();
    let form = found.form.clone()?;
    view.update(cx, |view, cx| view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("vault", &row), action: found.id.clone(), form: form.into() }, cx));
    view.read(cx).form().cloned()
}

/// The Vault's own sheet, opened on this computer (import, export).
fn vault6_sheet(w: &mut Workspace, which: Option<kuvo::settings::vault_sheets::Which>, window: &mut Window, cx: &mut Context<Workspace>) -> Option<gpui::Entity<kuvo::settings::vault_sheets::VaultSheet>> {
    let view = settings(w, "vault", window, cx);
    if let Some(which) = which {
        let client = view.read(cx).client().cloned()?;
        view.update(cx, |view, cx| view.show_vault_sheet(client, which, cx));
    }
    view.read(cx).vault_sheet().cloned()
}

/// Step `step` toward the Vault picture `shot`; whether there's another after it.
fn vault6_then(shot: &str, step: usize, w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> bool {
    use kuvo::settings::vault_sheets::Which;
    let n = shot.split('-').next().unwrap_or_default();
    match (n, step) {
        ("05" | "07", 1) => {
            if let Some(form) = vault6_form(w, "items", "add-key", window, cx) {
                form.update(cx, |form, cx| {
                    form.set_text("name", "Stripe Live", cx);
                    form.set_text("value", "sk_live_made_up_0000000000004xK9", cx);
                    if shot == "07-who-can-use-only-some" {
                        form.pick("who", serde_json::json!("some"), cx);
                        form.toggle_many("bots", "bot_mira", cx);
                        form.toggle_many("bots", "bot_captain", cx);
                    }
                });
            }
            false
        }
        ("p", 1) if shot.starts_with("p-item") => {
            let Some(row) = w.client().settings_page("vault").ok().and_then(|page| page.row("items")?.items.iter().find(|item| item.title == "GitHub").map(|item| item.id.clone())) else { return false };
            if let Some(form) = vault6_form(w, &row, "who", window, cx) && shot == "p-item-add" {
                form.update(cx, |form, cx| form.open_picker(window, cx));
            }
            false
        }
        ("p", 1) => {
            if let Some(form) = vault6_form(w, "items", "add-key", window, cx) {
                form.update(cx, |form, cx| {
                    form.set_text("name", "KUVO_MARKETPLACE_KEY", cx);
                    form.set_text("value", "made-up-0000000000004xK9", cx);
                    form.pick("who", serde_json::json!("some"), cx);
                    for bot in if shot.starts_with("p-many") { &["bot_11", "bot_26"][..] } else if shot == "p-few-missing" { &[][..] } else { &["bot_1"][..] } {
                        form.toggle_many("bots", bot, cx);
                    }
                    if shot == "p-few-only-here" {
                        form.pick("onlyHere", serde_json::json!(true), cx);
                    }
                });
            }
            shot == "p-many-found"
        }
        ("p", 2) => {
            let view = settings(w, "vault", window, cx);
            if let Some(form) = view.read(cx).form().cloned() {
                form.update(cx, |form, cx| form.search_picks("help", cx));
            }
            false
        }
        ("06", 1) => {
            if let Some(form) = vault6_form(w, "ask-q_herald0001", "give", window, cx) {
                form.update(cx, |form, cx| form.set_text("value", "sk-made-up-0000000000herald", cx));
            }
            false
        }
        ("08" | "x", 1) if matches!(shot, "08-add-file" | "x-file-too-big" | "x-file-empty") => {
            if let Some(form) = vault6_form(w, "items", "add-file", window, cx) {
                form.update(cx, |form, cx| match shot {
                    "x-file-too-big" => form.chose_file("file", "staging-dump.sql", vec![7u8; 720_000], cx),
                    "x-file-empty" => form.chose_file("file", "empty.env", Vec::new(), cx),
                    _ => form.chose_file("file", "staging.env", b"API_URL=https://staging.example\nMADE_UP=1\n".repeat(12), cx),
                });
            }
            false
        }
        ("09", 1) => {
            if let Some(form) = vault6_form(w, "items", "add-note", window, cx) {
                form.update(cx, |form, cx| {
                    form.set_text("name", "GitHub Recovery Codes", cx);
                    form.set_text("text", "8a4c-91f0  2b7e-55d1\n0c3f-a8e2  6d19-f4b7\n93ae-1c60  e7d2-0b45", cx);
                    form.pick("onlyHere", serde_json::json!(true), cx);
                });
            }
            false
        }
        ("10" | "11" | "12" | "13" | "x", 1) if !matches!(shot, "x-two-hundred" | "x-narrow" | "x-long-names") => {
            vault6_sheet(w, Some(Which::Import), window, cx);
            shot != "10-import-choose"
        }
        ("11" | "12" | "13" | "x", 2) => {
            let path = match shot {
                "13-import-encrypted" => "/made-up/bitwarden-encrypted.json",
                "x-import-refused" => "/made-up/broken-export.txt",
                "x-import-kinds" => "/made-up/bitwarden-export.json",
                _ => "/made-up/1Password-export.1pux",
            };
            if let Some(sheet) = vault6_sheet(w, None, window, cx) {
                sheet.update(cx, |sheet, cx| sheet.read_export(path.into(), cx));
            }
            matches!(n, "11" | "12")
        }
        ("11" | "12", 3) => {
            if let Some(sheet) = vault6_sheet(w, None, window, cx) {
                sheet.update(cx, |sheet, cx| {
                    for id in ["i_cloudflare", "i_figma", "i_linear", "i_namecheap", "i_oldstaging", "i_posthog", "i_stripe"] {
                        sheet.tick(id, cx);
                    }
                });
            }
            n == "12"
        }
        ("12", 4) => {
            if let Some(sheet) = vault6_sheet(w, None, window, cx) {
                sheet.update(cx, |sheet, cx| sheet.press(cx));
            }
            false
        }
        ("14" | "15", 1) => {
            vault6_sheet(w, Some(Which::Export), window, cx);
            n == "15"
        }
        ("15", 2) => {
            if let Some(sheet) = vault6_sheet(w, None, window, cx) {
                sheet.update(cx, |sheet, cx| sheet.export_to("/made-up/Documents/kuvo-vault-2026-12-11.json".into(), cx));
            }
            false
        }
        _ => false,
    }
}
settings_shot!(storage_open, "box//storage", "");
settings_shot!(storage_on_devbox, "box/key_devbox/storage", "");
/// On Storage, once it's read: what the pictures of its list and its question open.
fn storage_opens(slug: &str, page: &kuvo_box::settings_pages::Page, view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    if slug.starts_with("storage-in-use") {
        view.act(kuvo::settings::Act::Picks("worktrees-in-use".into()), cx);
    }
    if slug.starts_with("storage-in-use-picked") {
        let items = page.row("worktrees-in-use").and_then(|row| row.pick.clone()).expect("its list").items;
        for item in items.iter().filter(|item| item.can_be_picked()).take(3) {
            view.toggle_pick(&item.id, cx);
        }
    }
    if slug.starts_with("storage-alone-list") {
        view.act(kuvo::settings::Act::Picks("worktrees-alone".into()), cx);
    }
    if slug.starts_with("storage-alone-list-picked") {
        let items = page.row("worktrees-alone").and_then(|row| row.pick.clone()).expect("its list").items;
        for item in items.iter().take(2) {
            view.toggle_pick(&item.id, cx);
        }
    }
    if slug.starts_with("storage-old-sessions") {
        let (row, delete) = page.action("old-sessions", "delete").expect("Delete…");
        let form = delete.form.clone().expect("its question");
        view.act(kuvo::settings::Act::Form { at: kuvo::settings::At::of("storage", row), action: delete.id.clone(), form: form.into() }, cx);
    }
}
/// Runs on's menu open, in a new session's composer.
fn runs_on_open(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let landing = w.landing().clone();
    landing.update(cx, |composer, cx| composer.open_runs_on(window, cx));
}
/// devbox's settings, under Computers › devbox: its Agents.
fn computer_settings(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, &kuvo::settings::box_key("key_devbox", "agents"), window, cx);
}
fn this_mac(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "computer", window, cx);
}
/// A row's action or change on This Mac's page, asked first in the box's words.
fn this_mac_asks(w: &mut Workspace, row: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "computer", window, cx);
    let Some(row) = w.client().settings_page("computer").ok().and_then(|page| page.row(row).cloned()) else { return };
    let at = kuvo::settings::At::of("computer", &row);
    let act = match row.actions.first() {
        Some(action) => kuvo::settings::Act::Do { at, action: action.id.clone(), confirm: action.confirm.clone(), asked: false },
        None => kuvo::settings::Act::Change { at, value: serde_json::json!(false), asked: false },
    };
    view.update(cx, |view, cx| view.act(act, cx));
}
/// Files' Open System Settings, pressed on another computer's page.
fn this_mac_open_files(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    this_mac_asks(w, "allows-fullDiskAccess", window, cx);
}
fn clock(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "Clock", window, cx);
}
/// The coding agents down, as the box says over a conversation it couldn't read again.
fn conversation_agents_down(w: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let down = br#"{"message":"The coding agents keep stopping. Kuvo tries again in about 5 minutes.","reason":"agentsDown","action":{"label":"Try Again","route":"kuvo/agents/start"}}"#;
    let view = w.conversation().expect("the conversation").clone();
    view.update(cx, |view, cx| view.take(kuvo_box::ConversationUpdate::Failed(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(503, down))), cx));
}
fn models(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "Models", window, cx);
}
fn permissions(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "Permissions", window, cx);
}
fn browser(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "Browser", window, cx);
}
/// A computer's section that isn't in the desktop app yet.
fn elsewhere(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "Git", window, cx);
}
/// A machine's settings, the window still on this Mac.
fn machine(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "box/key_devbox/permissions", window, cx);
}
/// A computer that's away, and one on an older Kuvo.
fn away(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "box/key_studio/clock", window, cx);
}
fn older(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "box/key_old/clock", window, cx);
}
/// "notice" typed in your settings' search: what it finds on the computer's side is listed too.
fn search_yours(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "yours/general", window, cx);
    let field = view.read(cx).search_field().clone();
    field.update(cx, |field, cx| field.set_text("the", cx));
    window.focus(&field.focus_handle(cx), cx);
}
/// "sign" typed in a computer's search.
fn search_computer(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "Browser", window, cx);
    let field = view.read(cx).search_field().clone();
    field.update(cx, |field, cx| field.set_text("sign", cx));
    window.focus(&field.focus_handle(cx), cx);
}
/// What's found on some computers, with a sandbox on standby, one that's offline and one
/// this app doesn't reach.
fn search_apart(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "yours/general", window, cx);
    let field = view.read(cx).search_field().clone();
    field.update(cx, |field, cx| field.set_text("recent kuvo", cx));
    window.focus(&field.focus_handle(cx), cx);
}
/// A switch flipped after another app changed it: the box turns it down, and says what's there.
fn stale(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "Browser", window, cx);
    let row = w.client().settings_page("browser").ok().and_then(|page| page.row("offers").cloned());
    let _ = w.client().set_browser_settings(serde_json::json!({ "offersToSave": false }));
    if let Some(row) = row {
        view.update(cx, |view, cx| view.act(kuvo::settings::Act::Change { at: kuvo::settings::At::of("browser", &row), value: serde_json::json!(false), asked: false }, cx));
    }
}
/// A row of every kind a box may describe.
fn kinds(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    settings(w, "samples", window, cx);
}
/// Signing in to the account `key` among the plans over the app, as Add Account… opens them.
fn signing_in(w: &mut Workspace, key: &str, window: &mut Window, cx: &mut Context<Workspace>) -> gpui::Entity<SignIn> {
    settings(w, kuvo::settings::ACCOUNTS, window, cx);
    w.open_plans_on(&kuvo::plan_list::PlansAsked { adds: true, ..Default::default() }, cx);
    let opening = w.opening().cloned().expect("the plans");
    opening.read(cx).list().clone().update(cx, |list, cx| list.sign_in(key, cx));
    let sign_ins = opening.read(cx).sign_ins().clone();
    sign_ins.read(cx).sheet_of(key).cloned().expect("its sign-in")
}
/// The ways in, a legacy one apart and opened, and the environment's variable.
fn sign_in_choose(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    signing_in(w, "account-anthropic", window, cx);
}
/// A key, turned down.
fn sign_in_key(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sheet = signing_in(w, "account-openai", window, cx);
    let key = sheet.read(cx).key_field().clone();
    key.update(cx, |key, cx| key.set_text("not-a-real-key", cx));
    sheet.update(cx, |sheet, cx| sheet.submit_key(cx));
    window.focus(&key.focus_handle(cx), cx);
}
/// What a way asks before it starts (a region).
fn sign_in_form(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sheet = signing_in(w, "account-amazon-bedrock", window, cx);
    sheet.update(cx, |sheet, cx| {
        let way = sheet.ways().methods[0].clone();
        sheet.pick(way, cx);
    });
}
/// In the browser, waiting.
fn sign_in_browser(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    signing_in(w, "account-gitlab", window, cx);
}
/// A device code to enter on the page.
fn sign_in_device(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    signing_in(w, "account-github-copilot", window, cx).update(cx, |sheet, cx| sheet.submit_form(cx));
}
/// Claude Code's, which ends on a code to paste back: the field there at once, focused.
fn sign_in_code(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    signing_in(w, "agent-claude-code", window, cx);
}
/// Codex's in the browser, which comes back by itself: only a quiet wait.
fn sign_in_by_itself(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sheet = signing_in(w, "agent-codex-cli", window, cx);
    sheet.update(cx, |sheet, cx| {
        let way = sheet.ways().methods[0].clone();
        sheet.pick(way, cx);
    });
}
/// Antigravity's on another computer, which always ends on a code its page prints.
fn sign_in_printed_code(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    signing_in(w, "agent-antigravity", window, cx);
}
/// Claude Code's, which ends on a code to paste back: a code turned down.
fn sign_in_paste(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sheet = signing_in(w, "agent-claude-code", window, cx);
    sheet.update(cx, |sheet, cx| {
        sheet.paste_code("wrong-code", cx);
        sheet.submit_code(cx);
    });
}
fn sign_in_done(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sheet = signing_in(w, "agent-claude-code", window, cx);
    sheet.update(cx, |sheet, cx| {
        sheet.paste_code("stand-in-code", cx);
        sheet.submit_code(cx);
        sheet.ask_now(cx);
    });
}
/// Turned down on its page, in the box's words.
fn sign_in_failed(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let sheet = signing_in(w, "account-poe", window, cx);
    sheet.update(cx, |sheet, cx| sheet.ask_now(cx));
}

/// In a narrow window, the Sessions sidebar brought out by its button.
fn sessions_out(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_sidebar(window, cx);
}

/// The side panel on its New tab page.
fn panel_new_tab(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_panel(cx);
}

/// Two files open, the sign-up form showing, the folder's files beside it.
fn panel_file(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let root = kuvo::stand_in::git::website();
    workspace.preview_file(&format!("{root}/src/lib/validate.ts"), window, cx);
    workspace.preview_file(&format!("{root}/src/components/SignupForm.tsx"), window, cx);
    if let Some(tree) = workspace.panel().read(cx).files() {
        tree.update(cx, |tree, cx| {
            for folder in ["src", "src/components"] {
                tree.toggle(&format!("{root}/{folder}"), cx);
            }
        });
    }
}

fn stage_panel_previews(stand_in: &StandIn) {
    let root = kuvo::stand_in::git::website();
    stand_in.put_file(&format!("{root}/guide.md"), b"# Sign-up flow

The new form validates addresses before submitting, and keeps what a visitor typed.

## Checks

- [x] Keep the email address
- [ ] Add the success state

| Check | Result |
|---|---|
| Email | Passed |
| Confirmation | Pending |

```rust
fn valid(email: &str) -> bool {
    email.contains('@')
}
```

![Pricing hero](hero.png)
".to_vec());
    stand_in.put_file(&format!("{root}/hero.png"), encode_png(pricing_hero_image()));
    stand_in.put_file(&format!("{root}/results.csv"), b"Check,Passed,Pending
Email,14,0
Confirmation,8,2
Mobile,12,1
Desktop,16,0
".to_vec());
    stand_in.put_file(&format!("{root}/archive.bin"), vec![0, 1, 2, 3]);
}

fn panel_preview(workspace: &mut Workspace, name: &str, source: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    let root = kuvo::stand_in::git::website();
    workspace.preview_file(&format!("{root}/{name}"), window, cx);
    workspace.start_resize(px(900.), cx);
    workspace.resize_to(px(640.), window.viewport_size().width, cx);
    workspace.end_resize(cx);
    if let Some(file) = workspace.panel().read(cx).file() {
        file.update(cx, |file, cx| {
            file.toggle_tree(cx);
            file.set_source(source, cx);
        });
    }
}

fn panel_file_markdown(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "guide.md", false, window, cx);
}
fn panel_file_source(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "guide.md", true, window, cx);
}
/// (#5302) Text selected in a file in the side panel, rendered and as its source.
fn panel_file_selected(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "guide.md", false, window, cx);
    if let Some(file) = workspace.panel().read(cx).file() {
        file.update(cx, |file, cx| file.select_text("The new form", "typed.", window, cx));
    }
}
fn panel_file_source_selected(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "guide.md", true, window, cx);
    if let Some(file) = workspace.panel().read(cx).file() {
        file.update(cx, |file, cx| file.select_text("fn valid", "contains('@')", window, cx));
    }
}
fn panel_file_csv(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "results.csv", false, window, cx);
}
fn panel_file_picture(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "hero.png", false, window, cx);
}
fn panel_file_unknown(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_preview(workspace, "archive.bin", false, window, cx);
}

/// A made-up page with a security check on it: a heading, two lines and a button, as plain blocks.
fn asked_page_picture(width: u32, height: u32) -> image::RgbImage {
    let mut picture = image::RgbImage::from_pixel(width, height, image::Rgb([250, 250, 250]));
    for (x, y, w, h, color) in [(60, 90, 220, 22, [40, 44, 52]), (60, 130, 360, 10, [170, 174, 182]), (60, 150, 300, 10, [170, 174, 182]), (60, 200, 360, 120, [232, 234, 240]), (60, 350, 150, 38, [52, 96, 200])] {
        for (px, py) in (x..x + w).flat_map(|px| (y..y + h).map(move |py| (px, py))) {
            if px < width && py < height { picture.put_pixel(px, py, image::Rgb(color)); }
        }
    }
    picture
}

/// A list of messages as a page `across` wide shows it in a picture `width` by `height`, or, with
/// SHOTS_PAGES (a folder), that folder's `<slug>.jpg`: a page as Chrome drew it.
fn wide_page(slug: &str, width: u32, height: u32, across: f32) -> Vec<u8> {
    if let Some(folder) = std::env::var_os("SHOTS_PAGES") {
        let file = PathBuf::from(folder).join(format!("{slug}.jpg"));
        match std::fs::read(&file) {
            Ok(page) => return page,
            Err(_) => eprintln!("{slug}: no {} ({width} by {height})", file.display()),
        }
    }
    let zoom = width as f32 / across;
    let mut picture = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    let mut bar = |x: f32, y: f32, w: f32, h: f32, color: [u8; 3]| {
        for px in (x * zoom) as u32..(((x + w) * zoom) as u32).min(width) {
            for py in (y * zoom) as u32..(((y + h) * zoom) as u32).min(height) {
                picture.put_pixel(px, py, image::Rgb(color));
            }
        }
    };
    bar(0., 0., 1000., 40., [221, 221, 238]);
    bar(900., 10., 88., 20., [255, 255, 255]);
    let rows = (height as f32 / zoom / 38.) as u32 + 1;
    for row in 0..rows {
        let y = 40. + row as f32 * 38.;
        bar(40., y + 14., 90., 10., [40, 44, 52]);
        bar(160., y + 14., 420. + (row * 53 % 160) as f32, 10., [150, 154, 162]);
        bar(930., y + 14., 50., 10., [150, 154, 162]);
        bar(0., y + 37., 1000., 1., [224, 226, 232]);
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&picture).expect("a picture");
    jpeg
}

/// Changes and a side chat, Changes showing.
fn panel_side_and_changes(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Files, cx);
    changes(workspace, window, cx);
}

/// Another computer's browser, live (its page's picture comes after it opens).
fn panel_browser(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Browser(0), cx);
}

fn panel_browser_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_browser(workspace, window, cx);
    workspace.start_resize(px(0.), cx);
    workspace.resize_to(workspace.panel_width(), window.viewport_size().width, cx);
    workspace.end_resize(cx);
}

/// A terminal in the session's folder (what its shell printed comes after it opens).
fn panel_terminal(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Terminal(0), cx);
}

/// A dev server's output as it prints.
fn panel_process(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let command = serde_json::from_value(serde_json::json!({ "id": "sh_dev", "command": "bun run dev", "started": NOW - 95_000.0, "folder": kuvo::stand_in::git::website() })).expect("a command");
    workspace.arrive(kuvo::panel::Arrival::Process { session: "ses_signup".into(), command }, cx);
}

fn panel_subagents(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.arrive(kuvo::panel::Arrival::Subagents(None), cx);
}

/// One subagent open, its conversation in the tab.
fn panel_subagent_detail(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.arrive(kuvo::panel::Arrival::Subagents(Some("ses_limits".into())), cx);
}

/// A queued message taken back to edit (as its box gives it back): its words, and its picture
/// (sent with its bytes) and file back in the strip.
fn composer_edited(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    use base64::Engine as _;
    let composer = workspace.conversation().expect("the conversation").read(cx).composer().clone();
    // (Its picture kept, as Edit keeps one, in a folder of the shots' own.)
    cx.set_global(kuvo::pasted::PastedFolder(std::env::temp_dir().join("kuvo-shots-pasted")));
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_fn(96, 64, |x, y| if y < 20 { image::Rgba([220, 60, 60, 255]) } else if x % 24 < 12 { image::Rgba([240, 240, 245, 255]) } else { image::Rgba([200, 205, 215, 255]) }).write_to(&mut png, image::ImageFormat::Png).expect("a picture");
    let picture = kuvo_box::parts::File { uri: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png.into_inner())), name: Some("Pasted Image 2026-11-23 at 10.12.04.png".into()) };
    let file = kuvo_box::parts::File::at(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/stand_in/fixtures/SignupForm.tsx"));
    composer.update(cx, |composer, cx| composer.restore("[Image 1] The error still shows under the password field: move it under the email one.", &[picture, file], cx));
}

/// A side chat, its session's tab showing: its question, its agent's steps (the conversation
/// read, a page fetched, a file read) and its answer.
fn panel_side_chat(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::SideChat(Some("ses_side_shot".into())), cx);
}

/// A side chat that asks, folded.
fn side_chat_asking(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_side_chat(workspace, window, cx);
    let view = workspace.panel().read(cx).side_chat().expect("the side chat");
    view.update(cx, |view, cx| view.read_at_once(cx));
    let conversation = view.read(cx).conversation().expect("its conversation").clone();
    conversation.read(cx).asks().clone().update(cx, |card, cx| card.fold(cx));
}

fn side_model_picker(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    panel_side_chat(workspace, window, cx);
    let view = workspace.panel().read(cx).side_chat().expect("the side chat");
    let composer = view.read(cx).composer(cx);
    composer.update(cx, |composer, cx| {
        composer.read_at_once(cx);
        composer.open_model_picker(window, cx);
    });
}

/// Two side chats' tabs, each named after its session, the long one shortened.
fn panel_side_chat_named(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::SideChat(Some("ses_side_long".into())), cx);
    workspace.show_panel(Kind::SideChat(Some("ses_side_shot".into())), cx);
}

/// A side chat with a picture sent, its long answer above the composer, and a picture attached to
/// the next message.
fn side_chat_picture(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::SideChat(Some("ses_side_shot".into())), cx);
    let Some(view) = workspace.panel().read(cx).side_chat() else { return };
    let composer = view.read(cx).composer(cx);
    let path = sent_files_dir().join("side-chat-next.png");
    std::fs::write(&path, side_chat_png(false)).ok();
    composer.update(cx, |composer, cx| composer.attach([path], cx));
}

/// A side chat's picture as a message carries it, or its bytes.
fn side_chat_png(sent: bool) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    let accent = if sent { image::Rgba([210, 70, 70, 255]) } else { image::Rgba([70, 120, 210, 255]) };
    image::RgbaImage::from_fn(240, 150, |x, y| if (60..80).contains(&y) && (20..200).contains(&x) { accent } else if y < 30 { image::Rgba([228, 230, 236, 255]) } else { image::Rgba([247, 247, 250, 255]) }).write_to(&mut png, image::ImageFormat::Png).expect("a picture");
    png.into_inner()
}

/// A long side chat: a long answer, at its end above the composer.
fn side_chat_long(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::SideChat(Some("ses_side_shot".into())), cx);
}

/// A bot's conversation with the side panel opened from the title bar: the New tab page beside it.
fn panel_bot_chat(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_chat(workspace, window, cx);
    workspace.toggle_panel(cx);
}

/// A side chat beside a bot's conversation, with its question answered.
fn panel_bot_side_chat(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    bot_chat(workspace, window, cx);
    workspace.show_panel(Kind::SideChat(Some("ses_mira_side".into())), cx);
}

/// Many tabs: Changes, two files, a process, the subagents; a file showing.
fn panel_many_tabs(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Changes, cx);
    panel_process(workspace, window, cx);
    workspace.show_panel(Kind::Subagents, cx);
    let root = kuvo::stand_in::git::website();
    workspace.preview_file(&format!("{root}/src/lib/validate.ts"), window, cx);
    workspace.preview_file(&format!("{root}/src/components/SignupForm.tsx"), window, cx);
}

fn changes(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Changes, cx);
}

/// The sign-up form's staged changes, opened.
fn diff(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Changes, cx);
    let Some(view) = workspace.panel().read(cx).changes() else { return };
    view.update(cx, |view, cx| {
        let file = view.files().ready().and_then(|files| files.files.iter().find(|file| file.group == Group::Staged).cloned());
        if let Some(file) = file {
            view.open(file, cx);
        }
    });
}

/// Discarding the validation's changes, asked first.
fn discard(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Changes, cx);
    let Some(view) = workspace.panel().read(cx).changes() else { return };
    view.update(cx, |view, cx| {
        let file = view.files().ready().and_then(|files| files.files.iter().find(|file| file.path.ends_with("validate.ts")).cloned());
        if let Some(file) = file {
            view.confirm_discard(file, cx);
        }
    });
}

/// The website's folders, a few open, one that can't be read.
fn tree(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Files, cx);
    let Some(view) = workspace.panel().read(cx).files() else { return };
    let root = kuvo::stand_in::git::website();
    view.update(cx, |view, cx| {
        for folder in ["src", "src/components", "secrets"] {
            view.toggle(&format!("{root}/{folder}"), cx);
        }
    });
}

/// A folder its agent showed (`show_in_panel`, #5544): Files opened down to it, selected.
fn shown_folder(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let root = kuvo::stand_in::git::website();
    workspace.show_panel(Kind::Files, cx);
    workspace.panel().update(cx, |panel, cx| panel.reveal_folder(&format!("{root}/src/components"), cx));
}

/// The sign-up form, opened to read.
fn file(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    tree(workspace, window, cx);
    let path = format!("{}/src/components/SignupForm.tsx", kuvo::stand_in::git::website());
    workspace.preview_file(&path, window, cx);
}

fn branches(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_panel(Kind::Branches, cx);
}

/// Create Pull Request, the box's draft in it.
fn pull_request(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    branches(workspace, window, cx);
    let Some(view) = workspace.panel().read(cx).branches() else { return };
    view.update(cx, |view, cx| view.write_pull_request(window, cx));
}

/// Selects in the open conversation, from the first `from` to the end of `to` after it.
fn select(workspace: &mut Workspace, from: &str, to: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = workspace.conversation().expect("a conversation").clone();
    let found = view.update(cx, |view, cx| view.select_text(from, to, window, cx));
    assert!(found, "{from:?} … {to:?} isn't in the conversation");
}

/// A picture as a PNG: a soft wash from one colour to another, so its shape reads in a shot.
fn wash(width: u32, height: u32, from: [u8; 3], to: [u8; 3]) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(width, height, |x, y| {
        let t = (x as f32 / width as f32 + y as f32 / height as f32) / 2.;
        image::Rgb(std::array::from_fn(|n| (from[n] as f32 + (to[n] as f32 - from[n] as f32) * t) as u8))
    });
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Png).expect("a PNG");
    out.into_inner()
}

/// Messages of yours with pictures (one, three, a tall one, a wide one), and the agent's reply
/// showing one, at the end of the recipes chat; each a file on its computer.
fn stage_pictures(stand_in: &StandIn) {
    let file = |name: &str, bytes: Vec<u8>| {
        let path = format!("/Users/sam/Pictures/{name}");
        stand_in.put_file(&path, bytes);
        serde_json::json!({ "mime": "image/png", "name": name, "url": format!("file://{path}") })
    };
    let yours = |id: &str, ago: f64, text: &str, files: Vec<serde_json::Value>| serde_json::json!({ "type": "user", "id": id, "time": { "created": NOW - ago }, "text": text, "files": files });
    stand_in.add_message("ses_recipes", yours("msg_pic1", 400_000.0, "What's on this shelf?", vec![file("shelf.png", wash(1600, 1000, [214, 180, 140], [120, 84, 60]))]));
    let three = vec![
        file("fridge.png", wash(1200, 900, [180, 214, 230], [70, 110, 150])),
        file("pantry.png", wash(900, 1200, [230, 200, 160], [150, 100, 60])),
        file("spices.png", wash(1000, 1000, [200, 120, 90], [110, 50, 40])),
    ];
    stand_in.add_message("ses_recipes", yours("msg_pic2", 300_000.0, "And these three?", three));
    stand_in.add_message("ses_recipes", yours("msg_pic3", 200_000.0, "The whole recipe card", vec![file("card.png", wash(600, 2400, [240, 236, 220], [190, 180, 150]))]));
    stand_in.add_message("ses_recipes", yours("msg_pic4", 100_000.0, "And the counter, end to end", vec![file("counter.png", wash(3000, 600, [160, 170, 150], [80, 90, 70]))]));
    stand_in.put_file("/Users/sam/Pictures/stew.png", wash(1400, 900, [250, 210, 150], [200, 120, 70]));
    stand_in.add_message("ses_recipes", serde_json::json!({ "type": "assistant", "id": "msg_pic5", "time": { "created": NOW - 90_000.0, "completed": NOW - 80_000.0 }, "agent": "build", "finish": "stop", "content": [
        { "type": "text", "text": "Here's what you could make tonight:" },
        { "type": "tool", "id": "prt_pic", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file", "state": { "status": "completed", "input": { "path": "/Users/sam/Pictures/stew.png", "caption": "A lentil stew, with what's on the shelf" }, "content": [] } },
    ] }));
}

/// Real conversation turns for `show-file-pictures`: one single picture with a caption, and three
/// pictures in one turn forming the 3-across strip, with no redundant "Showed a file" step lines.
fn stage_show_file_pictures(stand_in: &StandIn, tall: bool) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Pricing & checkout visual check");
    });
    stand_in.put_file("/Users/sam/Projects/website/shots/pricing-hero.png", encode_png(pricing_hero_image()));
    stand_in.put_file("/Users/sam/Projects/website/shots/checkout-light.png", encode_png(checkout_desktop_image(false)));
    stand_in.put_file("/Users/sam/Projects/website/shots/checkout-dark.png", encode_png(checkout_desktop_image(true)));
    stand_in.put_file("/Users/sam/Projects/website/shots/checkout-narrow.png", encode_png(checkout_mobile_image()));

    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_sf_u1", "time": { "created": NOW - 240_000.0 },
        "text": "Can you show me how the new pricing page hero looks?"
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_sf_a1", "time": { "created": NOW - 230_000.0, "completed": NOW - 224_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": "Here’s the updated hero from the latest build:" },
            { "type": "tool", "id": "prt_sf_1", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/shots/pricing-hero.png", "caption": "Pricing hero at 1440 px — tighter headline spacing and the annual toggle." }, "content": [] } }
        ]
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_sf_u2", "time": { "created": NOW - 160_000.0 },
        "text": "Compare light, dark, and the narrow checkout state together."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_sf_a2", "time": { "created": NOW - 150_000.0, "completed": NOW - 142_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": "All three states side by side:" },
            { "type": "tool", "id": "prt_sf_2", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/shots/checkout-light.png", "caption": "Light mode" }, "content": [] } },
            { "type": "tool", "id": "prt_sf_3", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/shots/checkout-dark.png", "caption": "Dark mode" }, "content": [] } },
            { "type": "tool", "id": "prt_sf_4", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/shots/checkout-narrow.png", "caption": "Narrow (390 px)" }, "content": [] } }
        ]
    }));
    if tall {
        stand_in.add_message("ses_dark", json!({
            "type": "user", "id": "msg_sf_u3", "time": { "created": NOW - 100_000.0 },
            "text": "And the narrow one on its own?"
        }));
        stand_in.add_message("ses_dark", json!({
            "type": "assistant", "id": "msg_sf_a3", "time": { "created": NOW - 90_000.0, "completed": NOW - 84_000.0 },
            "agent": "build", "finish": "stop",
            "content": [
                { "type": "text", "text": "Here it is at full height:" },
                { "type": "tool", "id": "prt_sf_5", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
                  "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/shots/checkout-narrow.png", "caption": "Narrow (390 px), whole" }, "content": [] } }
            ]
        }));
    }
}

/// Real conversation turns for `show-file-cards`: PDF + Markdown cards, missing file tombstones
/// (with no retry), and a still-running `kuvo-browser_show_file` call keeping its quiet step line.
fn stage_show_file_cards(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Release artifacts & notes");
    });
    let mut pdf = b"%PDF-1.7\n".to_vec();
    pdf.resize(2_516_582, b' '); // 2.4 MB
    stand_in.put_file("/Users/sam/Projects/website/docs/release/Q4-launch-report.pdf", pdf);
    let mut md = b"# Schema migration plan\n\n1. Backfill new columns\n2. Switch reads\n".to_vec();
    md.resize(18_432, b' '); // 18 KB
    stand_in.put_file("/Users/sam/Projects/website/docs/release/migration-plan.md", md);
    // Intentionally omit `old-wireframe.png` and `draft-notes.pdf` so `file_bytes` / `file_info`
    // return real `NotFound` and render the calm dashed "Missing" rows without retry.

    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_sfc_u1", "time": { "created": NOW - 240_000.0 },
        "text": "Export the release summary as a PDF and show me the migration notes too."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_sfc_a1", "time": { "created": NOW - 230_000.0, "completed": NOW - 222_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": "Both files are ready in `docs/release`:" },
            { "type": "tool", "id": "prt_sfc_1", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/docs/release/Q4-launch-report.pdf", "caption": "Executive summary and rollout timeline for Thursday." }, "content": [] } },
            { "type": "tool", "id": "prt_sfc_2", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/docs/release/migration-plan.md", "caption": "Step-by-step schema migration checklist." }, "content": [] } }
        ]
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_sfc_u2", "time": { "created": NOW - 140_000.0 },
        "text": "Pull up the earlier wireframe and draft notes from Tuesday."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_sfc_a2", "time": { "created": NOW - 130_000.0, "completed": NOW - 124_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": "Here are the two files from earlier:" },
            { "type": "tool", "id": "prt_sfc_3", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/tmp/old-wireframe.png", "caption": "Initial hero wireframe before the copy pass." }, "content": [] } },
            { "type": "tool", "id": "prt_sfc_4", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "completed", "input": { "path": "/Users/sam/Projects/website/tmp/draft-notes.pdf" }, "content": [] } }
        ]
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_sfc_u3", "time": { "created": NOW - 30_000.0 },
        "text": "And grab the updated mobile nav screenshot too."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_sfc_a3", "time": { "created": NOW - 20_000.0 },
        "agent": "build",
        "content": [
            { "type": "text", "text": "Capturing the mobile nav now:" },
            { "type": "tool", "id": "prt_sfc_5", "name": "kuvo-browser_show_file", "title": "Showed a file", "doing": "Showing a file",
              "state": { "status": "running", "input": { "path": "/Users/sam/Projects/website/shots/mobile-nav.png" } } }
        ]
    }));
}

/// What `cargo test` prints, to `lines` lines (colour codes and all), and its last lines once done.
fn running_output_printed(lines: usize, done: bool) -> String {
    let mut out = vec![
        "   \u{1b}[1;32mCompiling\u{1b}[0m kuvo v0.9.0 (/Users/sam/Projects/website/app)".to_owned(),
        "    \u{1b}[1;32mFinished\u{1b}[0m `test` profile [unoptimized + debuginfo] target(s) in 41.27s".to_owned(),
        "     \u{1b}[1;32mRunning\u{1b}[0m unittests src/lib.rs (target/debug/deps/kuvo-5f1c2a9e0b7d4c31)".to_owned(),
        String::new(),
        "running 212 tests".to_owned(),
    ];
    let areas = ["settings::appearance", "settings::borders", "settings::contrast", "settings::dark", "theme::tokens", "theme::wash"];
    let mut at = 0;
    while out.len() < lines {
        let area = areas[at % areas.len()];
        out.push(format!("test {area}::tests::case_{at:03}_keeps_its_border_in_both_themes ... \u{1b}[32mok\u{1b}[0m"));
        at += 1;
    }
    out.truncate(lines);
    if done {
        out.push(String::new());
        out.push("test result: \u{1b}[32mok\u{1b}[0m. 212 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.84s".to_owned());
    }
    out.join("\n")
}

/// The turn the running-output screens draw: a command (after two files read, `grouped`) that's
/// printed `lines` lines so far, or (`done`) finished.
fn running_output_turn(grouped: bool, lines: usize, done: bool) -> serde_json::Value {
    use serde_json::json;
    let command = "cargo test -p kuvo settings";
    let shell = if done {
        json!({ "type": "tool", "id": "prt_lo_sh", "name": "shell", "state": {
            "status": "completed", "input": { "command": command },
            "content": [{ "type": "text", "text": running_output_printed(lines, true) }],
            "metadata": { "output": running_output_printed(lines, true), "exit": 0 }
        } })
    } else {
        json!({ "type": "tool", "id": "prt_lo_sh", "name": "shell", "state": {
            "status": "running", "input": { "command": command },
            "metadata": { "output": running_output_printed(lines, false) }
        } })
    };
    let mut content = vec![json!({ "type": "text", "text": "The border token is in. Running the settings tests again:" })];
    if grouped {
        for (id, file) in [("prt_lo_r1", "src/settings/borders.rs"), ("prt_lo_r2", "src/theme/tokens.rs")] {
            content.push(json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/Projects/website/app/{file}") }, "content": [{ "type": "text", "text": "…" }] } }));
        }
    }
    content.push(shell);
    let mut message = json!({ "type": "assistant", "id": "msg_lo_a1", "time": { "created": NOW - 30_000.0 }, "agent": "build", "content": content });
    if done {
        message["time"]["completed"] = json!(NOW - 2_000.0);
        message["finish"] = json!("stop");
    }
    message
}

/// The running-output screens' conversation: you asked, and the command has printed its first
/// three lines.
fn stage_running_output(stand_in: &StandIn, grouped: bool) {
    use serde_json::json;
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_lo_u1", "time": { "created": NOW - 40_000.0 },
        "text": "Run the settings tests again now that the border token is in."
    }));
    stand_in.add_message("ses_dark", running_output_turn(grouped, 3, false));
    stand_in.set_running("ses_dark", true);
}

/// Real conversation turn for `tool-details`: command with output, file edit with diff, sent
/// message, Work Queue update, scheduled wake-up, canceled wake-up, failed call, and an unknown
/// MCP tool fallback — rendered in the real ConversationView.
fn stage_tool_details(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Finish shown-files view and update Mira");
    });
    let patch = "\
--- a/gpui/kuvo/src/entries.rs
+++ b/gpui/kuvo/src/entries.rs
@@ -512,7 +512,10 @@ fn folds(items: &[(Rc<Step>, usize)]) -> bool {
 fn is_completed_show_file(content: &Content) -> bool {
     match content {
         Content::Tool { name, state, .. } if name == \"kuvo-browser_show_file\" => {
-            state_status(state) == Some(\"completed\")
+            let done = state_status(state) == Some(\"completed\");
+            let has_path = input_path(state).is_some();
+            done && has_path
         }
         _ => false,
     }
 }";

    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_td_u1", "time": { "created": NOW - 180_000.0 },
        "text": "Finish wiring the shown-files view, run the unit tests, let Mira know, update #231, remind me at 19:30 to check the release build, cancel the groundwork reminder, close #999, and log the dark mode border issue in Linear."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_td_a1", "time": { "created": NOW - 160_000.0, "completed": NOW - 120_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            {
                "type": "tool", "id": "prt_td_0", "name": "shell",
                "state": {
                    "status": "completed",
                    "input": { "command": "cargo test -p kuvo shown_files" },
                    "content": [{ "type": "text", "text": "running 7 tests\ntest shown_files::tests::adapt_maps_document_states ... ok\ntest shown_files::tests::adapt_maps_picture_missing_vs_failed ... ok\ntest result: ok. 7 passed; 0 failed; 0 ignored" }]
                }
            },
            {
                "type": "tool", "id": "prt_td_1", "name": "edit",
                "state": {
                    "status": "completed",
                    "input": { "filePath": "/Users/sam/Projects/kuvo/gpui/kuvo/src/entries.rs" },
                    "content": [{ "type": "text", "text": "Edited." }],
                    "metadata": {
                        "files": [{
                            "file": "/Users/sam/Projects/kuvo/gpui/kuvo/src/entries.rs",
                            "patch": patch,
                            "additions": 3,
                            "deletions": 1,
                            "status": "modified"
                        }]
                    }
                }
            },
            {
                "type": "tool", "id": "prt_td_2", "name": "kuvo-browser_send_message",
                "title": "Sent a message", "doing": "Sending a message",
                "state": {
                    "status": "completed",
                    "input": {
                        "to": "&Mira (ses_1ac77df1a001YU3j)",
                        "wait": false,
                        "text": "Groundwork is merged and Flow is wired into ConversationView. All 7 shown-files tests pass."
                    },
                    "content": [{ "type": "text", "text": "Delivered to &Mira (ses_1ac77df1a001YU3j)." }]
                }
            },
            {
                "type": "tool", "id": "prt_td_3", "name": "kuvo-browser_queue_update",
                "title": "Updated a Work Queue item", "doing": "Updating a Work Queue item",
                "state": {
                    "status": "completed",
                    "input": {
                        "item": "231",
                        "status": "in-review",
                        "note": "Flow view wired to kuvo/900c-groundwork; light and dark shots rendered."
                    },
                    "content": [{ "type": "text", "text": "Updated #231 — status set to In review." }]
                }
            },
            {
                "type": "tool", "id": "prt_td_4", "name": "kuvo-browser_schedule_wake_up",
                "title": "Scheduled a wake-up", "doing": "Scheduling a wake-up",
                // (When it's due, as its box says it: 19:30 that day, here.)
                "wakeAt": local_time_today(19, 30),
                "state": {
                    "status": "completed",
                    "input": {
                        "when": "today 19:30",
                        "summary": "Check whether the release build passed",
                        "note": "Check CI for kuvo/900-batch-c-drafts and report any failing checks."
                    },
                    "content": [{ "type": "text", "text": "Scheduled wake_8f2a for today at 19:30 (+03:00)." }]
                }
            },
            {
                "type": "tool", "id": "prt_td_5", "name": "kuvo-browser_cancel_wake_up", "cancelSummary": "Check groundwork branch",
                "title": "Canceled a wake-up", "doing": "Canceling a wake-up",
                "state": {
                    "status": "completed",
                    "input": { "id": "wake_4b19" },
                    "content": [{ "type": "text", "text": "Canceled wake_4b19 (Check groundwork branch)." }]
                }
            },
            {
                "type": "tool", "id": "prt_td_6", "name": "kuvo-browser_queue_update",
                "title": "Updated a Work Queue item", "doing": "Updating a Work Queue item",
                "state": {
                    "status": "failed",
                    "input": { "item": "999", "status": "done" },
                    "error": "Error: #999 not found"
                }
            },
            {
                "type": "tool", "id": "prt_td_7", "name": "linear_create_issue",
                "title": "Linear · Create issue", "doing": "Linear · Creating issue",
                "state": {
                    "status": "completed",
                    "input": {
                        "team_id": "team_9f2a8b1c",
                        "draft": false,
                        "title": "Tighten dark mode borders",
                        "description": "Hairline borders on cards blend into the page background in dark appearance."
                    },
                    "content": [{ "type": "text", "text": "Created KUV-412 in Design Backlog." }]
                }
            },
            {
                "type": "text",
                "text": "All seven shown-files tests pass, Mira has the update, #231 is now In review, the 19:30 wake-up is set, the groundwork reminder is canceled, and KUV-412 is logged in Linear. I couldn’t close #999 because that item wasn’t found."
            }
        ]
    }));
}

/// Real conversation for `agent-messages`: a received message from another agent, a sent message
/// in the middle of a turn (outside the step group, not counted in the summary), a sent message
/// with a waited reply (`To` followed immediately by `From`), and a failed send.
fn stage_agent_messages(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Coordinate beta.35 release");
    });

    // 1. Received message from another agent (note leading `&` in metadata is stripped).
    stand_in.add_message("ses_dark", json!({
        "type": "user",
        "id": "msg_am_recv",
        "time": { "created": NOW - 240_000.0 },
        "text": "[From &Check the other forms] The profile form resets email when the server rejects it too. Sharing the validation helper should fix both.",
        "metadata": {
            "kuvo": {
                "parts": {
                    "words": "The profile form resets email when the server rejects it too. Sharing the validation helper should fix both.",
                    "mail": { "name": "&Check the other forms", "session": "ses_sub" }
                }
            }
        }
    }));

    // 2. Assistant turn: steps before, sent message mid-turn (leaves the step group), steps after,
    //    sent message with waited reply, failed send, and wrap-up text.
    stand_in.add_message("ses_dark", json!({
        "type": "assistant",
        "id": "msg_am_a1",
        "time": { "created": NOW - 180_000.0, "completed": NOW - 120_000.0 },
        "agent": "build",
        "finish": "stop",
        "content": [
            {
                "type": "tool",
                "id": "prt_am_0",
                "name": "read",
                "state": {
                    "status": "completed",
                    "input": { "filePath": "/Users/sam/Projects/kuvo/src/lib/validate.ts" },
                    "content": [{ "type": "text", "text": "export function validateEmail() {}" }]
                }
            },
            {
                "type": "tool",
                "id": "prt_am_1",
                "name": "shell",
                "state": {
                    "status": "completed",
                    "input": { "command": "cargo test -p kuvo --lib" },
                    "content": [{ "type": "text", "text": "test result: ok. 110 passed; 0 failed" }]
                }
            },
            {
                "type": "tool",
                "id": "prt_am_2",
                "name": "kuvo-browser_send_message",
                "title": "Sent a message",
                "doing": "Sending a message",
                "sendResult": { "outcome": "sent", "target": "Mira", "words": "Sent." },
                "state": {
                    "status": "completed",
                    "input": {
                        "to": "ses_mira",
                        "wait": false,
                        "text": "Groundwork is merged and the shared validation helper covers both forms. Ready for review."
                    },
                    "content": [{
                        "type": "text",
                        "text": "Sent to Mira. Its answer, if it writes one, comes to you as a message."
                    }]
                }
            },
            {
                "type": "text",
                "text": "I let Mira know the form fix is ready. Checking release status and kicking off the package next."
            },
            {
                "type": "tool",
                "id": "prt_am_3",
                "name": "kuvo-browser_send_message",
                "title": "Sent a message",
                "doing": "Sending a message",
                "sendResult": { "outcome": "sent", "target": "&Release helper (ses_rel)", "words": "Sent." },
                "sendReply": { "from": "Release helper", "text": "Both builds are green and notarized. Good to tag when ready." },
                "state": {
                    "status": "completed",
                    "input": {
                        "to": "&Release helper (ses_rel)",
                        "wait": true,
                        "text": "Is beta.35 green on macOS and Linux?"
                    },
                    "content": [{
                        "type": "text",
                        "text": "Release helper answered:\n\nBoth builds are green and notarized. Good to tag when ready."
                    }]
                }
            },
            {
                "type": "tool",
                "id": "prt_am_4",
                "name": "kuvo-browser_send_message",
                "title": "Sent a message",
                "doing": "Sending a message",
                "sendResult": { "outcome": "failed", "target": "Build runner", "words": "It wasn't delivered." },
                "state": {
                    "status": "failed",
                    "input": {
                        "to": "ses_build",
                        "wait": false,
                        "text": "Trigger the beta.35 release package."
                    },
                    "error": "Error: Build runner can't be reached now. Try again later."
                }
            },
            {
                "type": "text",
                "text": "Release helper confirmed macOS and Linux are green, but Build runner couldn’t be reached to start packaging. I can retry once it’s back online."
            }
        ]
    }));
}

/// `hour:minute` on `NOW`'s day where the shots are taken, in milliseconds since the epoch.
fn local_time_today(hour: i64, minute: i64) -> i64 {
    let now = (NOW / 1000.0) as i64;
    let offset = kuvo::pasted::utc_offset(now);
    let day = (now + offset).div_euclid(86_400) * 86_400;
    (day + hour * 3600 + minute * 60 - offset) * 1000
}

fn encode_png(img: image::RgbImage) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    img.write_to(&mut bytes, image::ImageFormat::Png).expect("encode stand-in PNG");
    bytes.into_inner()
}

fn fill_round_rect(img: &mut image::RgbImage, x: i32, y: i32, w: i32, h: i32, r: i32, color: [u8; 3]) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let r = r.min(w / 2).min(h / 2).max(0);
    let (x0, y0, x1, y1) = (x.max(0), y.max(0), (x + w).min(iw), (y + h).min(ih));
    let rf = r as f32;
    for py in y0..y1 {
        for px in x0..x1 {
            let (lx, ly) = (px - x, py - y);
            let dx = if lx < r { r - lx } else if lx >= w - r { lx - (w - r - 1) } else { 0 };
            let dy = if ly < r { r - ly } else if ly >= h - r { ly - (h - r - 1) } else { 0 };
            if dx == 0 && dy == 0 {
                img.put_pixel(px as u32, py as u32, image::Rgb(color));
            } else {
                let dist = ((dx * dx + dy * dy) as f32).sqrt();
                if dist <= rf - 0.5 {
                    img.put_pixel(px as u32, py as u32, image::Rgb(color));
                } else if dist < rf + 0.5 {
                    let alpha = (rf + 0.5 - dist).clamp(0.0, 1.0);
                    let dst = img.get_pixel(px as u32, py as u32).0;
                    let blended = std::array::from_fn(|i| (dst[i] as f32 * (1.0 - alpha) + color[i] as f32 * alpha).round() as u8);
                    img.put_pixel(px as u32, py as u32, image::Rgb(blended));
                }
            }
        }
    }
}

fn bordered_round_rect(img: &mut image::RgbImage, x: i32, y: i32, w: i32, h: i32, r: i32, bw: i32, border: [u8; 3], fill: [u8; 3]) {
    fill_round_rect(img, x, y, w, h, r, border);
    fill_round_rect(img, x + bw, y + bw, w - bw * 2, h - bw * 2, (r - bw).max(0), fill);
}

fn fill_circle(img: &mut image::RgbImage, cx: i32, cy: i32, r: i32, color: [u8; 3]) {
    fill_round_rect(img, cx - r, cy - r, r * 2, r * 2, r, color);
}

fn pricing_hero_image() -> image::RgbImage {
    let (w, h) = (800, 500);
    let mut img = image::RgbImage::from_fn(w, h, |x, y| {
        let (t, s) = (y as f32 / h as f32, x as f32 / w as f32);
        image::Rgb([(247.0 - t * 6.0 - s * 4.0) as u8, (248.0 - t * 5.0 - s * 2.0) as u8, (252.0 - t * 2.0) as u8])
    });
    fill_round_rect(&mut img, 0, 0, 800, 38, 0, [255, 255, 255]);
    fill_round_rect(&mut img, 0, 38, 800, 1, 0, [232, 234, 240]);
    fill_circle(&mut img, 22, 19, 5, [238, 106, 95]);
    fill_circle(&mut img, 39, 19, 5, [244, 191, 79]);
    fill_circle(&mut img, 56, 19, 5, [97, 197, 84]);
    fill_round_rect(&mut img, 265, 9, 270, 20, 10, [242, 244, 248]);
    fill_round_rect(&mut img, 352, 17, 96, 4, 2, [175, 182, 194]);
    fill_round_rect(&mut img, 56, 56, 22, 22, 6, [25, 28, 36]);
    fill_round_rect(&mut img, 88, 64, 54, 7, 3, [40, 44, 54]);
    for (i, nw) in [44, 48, 38].into_iter().enumerate() {
        fill_round_rect(&mut img, 320 + i as i32 * 64, 65, nw, 5, 2, [150, 156, 168]);
    }
    fill_round_rect(&mut img, 676, 56, 68, 24, 12, [25, 28, 36]);
    fill_round_rect(&mut img, 224, 106, 352, 18, 6, [26, 29, 38]);
    fill_round_rect(&mut img, 276, 134, 248, 12, 4, [132, 140, 154]);
    fill_round_rect(&mut img, 324, 154, 152, 8, 4, [166, 173, 186]);
    bordered_round_rect(&mut img, 304, 178, 192, 32, 16, 1, [224, 228, 236], [255, 255, 255]);
    fill_round_rect(&mut img, 326, 191, 56, 6, 3, [140, 146, 160]);
    fill_round_rect(&mut img, 404, 182, 88, 24, 12, [10, 122, 255]);
    fill_round_rect(&mut img, 424, 191, 48, 6, 3, [255, 255, 255]);
    for (idx, cx) in [56, 292, 528].into_iter().enumerate() {
        let featured = idx == 1;
        bordered_round_rect(&mut img, cx, 230, 216, 236, 14, if featured { 2 } else { 1 }, if featured { [10, 122, 255] } else { [226, 230, 238] }, [255, 255, 255]);
        if featured {
            fill_round_rect(&mut img, cx + 18, 248, 64, 18, 9, [231, 242, 255]);
            fill_round_rect(&mut img, cx + 29, 255, 42, 4, 2, [10, 122, 255]);
        } else {
            fill_round_rect(&mut img, cx + 18, 252, 56, 8, 4, [152, 158, 170]);
        }
        fill_round_rect(&mut img, cx + 18, 278, 76, 22, 5, [28, 31, 40]);
        fill_round_rect(&mut img, cx + 102, 289, 34, 7, 3, [170, 176, 188]);
        fill_round_rect(&mut img, cx + 18, 314, 180, 30, 8, if featured { [10, 122, 255] } else { [242, 244, 248] });
        fill_round_rect(&mut img, cx + 64, 326, 88, 6, 3, if featured { [255, 255, 255] } else { [54, 58, 68] });
        fill_round_rect(&mut img, cx + 18, 358, 180, 1, 0, [236, 238, 244]);
        for row in 0..4 {
            let ry = 374 + row * 20;
            fill_circle(&mut img, cx + 24, ry + 4, 4, if featured { [10, 122, 255] } else { [46, 158, 91] });
            let lw = 112 + ((idx * 17 + row as usize * 23) % 44) as i32;
            fill_round_rect(&mut img, cx + 38, ry + 1, lw, 6, 3, [142, 148, 162]);
        }
    }
    img
}

fn checkout_desktop_image(dark: bool) -> image::RgbImage {
    let (bg, card, well, border, text, muted, accent) = if dark {
        ([18, 19, 23], [28, 30, 36], [22, 24, 29], [48, 52, 62], [236, 238, 244], [126, 132, 148], [46, 139, 255])
    } else {
        ([245, 246, 249], [255, 255, 255], [244, 245, 248], [226, 229, 236], [34, 37, 46], [152, 158, 172], [10, 122, 255])
    };
    let mut img = image::RgbImage::from_pixel(720, 500, image::Rgb(bg));
    fill_round_rect(&mut img, 0, 0, 720, 44, 0, card);
    fill_round_rect(&mut img, 0, 44, 720, 1, 0, border);
    fill_round_rect(&mut img, 28, 14, 18, 18, 5, accent);
    fill_round_rect(&mut img, 56, 19, 92, 8, 4, text);
    fill_round_rect(&mut img, 616, 16, 76, 14, 7, well);
    bordered_round_rect(&mut img, 28, 68, 296, 396, 14, 1, border, card);
    fill_round_rect(&mut img, 50, 92, 118, 10, 4, text);
    fill_round_rect(&mut img, 50, 112, 164, 6, 3, muted);
    bordered_round_rect(&mut img, 50, 138, 252, 74, 10, 1, border, well);
    fill_round_rect(&mut img, 64, 154, 42, 42, 9, accent);
    fill_round_rect(&mut img, 118, 160, 102, 9, 4, text);
    fill_round_rect(&mut img, 118, 178, 136, 6, 3, muted);
    for row in 0..3 {
        let ry = 236 + row * 34;
        fill_round_rect(&mut img, 50, ry, 124 - row * 12, 7, 3, muted);
        fill_round_rect(&mut img, 254, ry, 48, 7, 3, text);
        fill_round_rect(&mut img, 50, ry + 18, 252, 1, 0, border);
    }
    fill_round_rect(&mut img, 50, 356, 76, 11, 4, text);
    fill_round_rect(&mut img, 222, 352, 80, 18, 5, text);
    fill_round_rect(&mut img, 50, 404, 252, 36, 9, well);
    fill_circle(&mut img, 68, 422, 6, [46, 158, 91]);
    fill_round_rect(&mut img, 84, 419, 178, 6, 3, muted);
    bordered_round_rect(&mut img, 344, 68, 348, 396, 14, 1, border, card);
    fill_round_rect(&mut img, 368, 92, 134, 10, 4, text);
    fill_round_rect(&mut img, 368, 120, 300, 36, 9, text);
    fill_round_rect(&mut img, 474, 135, 88, 7, 3, card);
    for (idx, label_w) in [72, 96, 64].into_iter().enumerate() {
        let fy = 180 + idx as i32 * 64;
        fill_round_rect(&mut img, 368, fy, label_w, 6, 3, muted);
        bordered_round_rect(&mut img, 368, fy + 14, 300, 34, 8, 1, border, well);
        fill_round_rect(&mut img, 382, fy + 28, 132 + idx as i32 * 18, 6, 3, muted);
    }
    fill_round_rect(&mut img, 368, 384, 300, 42, 10, accent);
    fill_round_rect(&mut img, 468, 401, 100, 8, 4, [255, 255, 255]);
    img
}

fn checkout_mobile_image() -> image::RgbImage {
    let (bg, card, well, border, text, muted, accent) = ([245, 246, 249], [255, 255, 255], [243, 244, 248], [226, 229, 236], [34, 37, 46], [150, 156, 170], [10, 122, 255]);
    let mut img = image::RgbImage::from_pixel(420, 560, image::Rgb(bg));
    fill_round_rect(&mut img, 0, 0, 420, 54, 0, card);
    fill_round_rect(&mut img, 0, 54, 420, 1, 0, border);
    fill_round_rect(&mut img, 170, 10, 80, 6, 3, [215, 218, 226]);
    fill_round_rect(&mut img, 24, 28, 18, 16, 4, accent);
    fill_round_rect(&mut img, 52, 32, 118, 8, 4, text);
    fill_round_rect(&mut img, 344, 30, 52, 12, 6, well);
    bordered_round_rect(&mut img, 20, 72, 380, 92, 14, 1, border, card);
    fill_round_rect(&mut img, 36, 90, 48, 48, 10, accent);
    fill_round_rect(&mut img, 98, 96, 132, 9, 4, text);
    fill_round_rect(&mut img, 98, 114, 168, 6, 3, muted);
    fill_round_rect(&mut img, 314, 102, 68, 14, 5, text);
    bordered_round_rect(&mut img, 20, 180, 380, 356, 14, 1, border, card);
    fill_round_rect(&mut img, 36, 200, 348, 40, 10, text);
    fill_round_rect(&mut img, 160, 217, 100, 7, 3, card);
    for (idx, lw) in [78, 104, 68].into_iter().enumerate() {
        let fy = 262 + idx as i32 * 64;
        fill_round_rect(&mut img, 36, fy, lw, 6, 3, muted);
        bordered_round_rect(&mut img, 36, fy + 14, 348, 36, 9, 1, border, well);
        fill_round_rect(&mut img, 50, fy + 29, 152 + idx as i32 * 14, 6, 3, muted);
    }
    fill_round_rect(&mut img, 36, 472, 348, 44, 11, accent);
    fill_round_rect(&mut img, 154, 490, 112, 8, 4, [255, 255, 255]);
    img
}

/// The pictures staged, with one opened in the viewer.
fn open_a_picture(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.open_picture("msg_pic2#1", window, cx));
    }
}

/// A conversation with a single picture, opened in the Stage viewer (no nav arrows or filmstrip).
fn open_single_picture(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.open_picture("msg_single_pic#0", window, cx));
    }
}

fn stage_single_picture(stand_in: &StandIn) {
    use serde_json::json;
    let path = "/Users/sam/Projects/website/shots/pricing-hero.png";
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Pricing hero review");
    });
    stand_in.put_file(path, encode_png(pricing_hero_image()));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_single_pic", "time": { "created": NOW - 60_000.0 },
        "text": "Does the new pricing hero spacing look balanced?",
        "files": [{ "mime": "image/png", "name": "pricing-hero.png", "url": format!("file://{path}") }],
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_single_reply",
        "time": { "created": NOW - 50_000.0, "completed": NOW - 45_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": "Yes — the headline spacing, tier cards, and primary button contrast look balanced." },
        ],
    }));
}

/// Real conversation with a long steps-group summary line and a question card with long options
/// (reproducing `.feedback/text-overflow.png` and option overflow in light and dark).
fn stage_text_overflow(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Outputs popover rework & image viewer");
    });
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_ov_u1", "time": { "created": NOW - 120_000.0 },
        "text": "Queue the Outputs popover rework, check the image viewer branch, and ask which draft direction to pursue first."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_ov_a1", "time": { "created": NOW - 110_000.0, "completed": NOW - 95_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "tool", "id": "ov_1", "name": "kuvo-browser_queue_list", "title": "Listed the Work Queue", "doing": "Listing the Work Queue", "state": { "status": "completed", "input": { "search": "image viewer" }, "content": [{ "type": "text", "text": "2 items" }] } },
            { "type": "tool", "id": "ov_2", "name": "shell", "state": { "status": "completed", "input": { "command": "cd ~/Projects/kuvo-ai && git worktree add -q -b kuvo/900d-popover-viewer ~/.kuvo-code/tmp/sol/900d main" }, "content": [{ "type": "text", "text": "" }] } },
            { "type": "tool", "id": "ov_3", "name": "kuvo-browser_queue_add", "queueNumber": 932, "title": "Added \"Outputs popover rework (cluttered, hundreds of sessions, unclear wake-ups)\" to the Work Queue", "doing": "Adding to the Work Queue", "state": { "status": "completed", "input": { "title": "Outputs popover rework (cluttered, hundreds of sessions, unclear wake-ups)" }, "content": [{ "type": "text", "text": "Added #932" }] } },
            { "type": "tool", "id": "ov_4", "name": "kuvo-browser_start_session", "title": "Started a session", "doing": "Starting a session", "state": { "status": "completed", "input": { "title": "Drafts: one image viewer + a calmer Outputs popover (Gemini Neon)" }, "content": [{ "type": "text", "text": "Started" }] } },
            { "type": "tool", "id": "ov_5", "name": "shell", "state": { "status": "completed", "input": { "command": "cd ~/.kuvo-code/bots/bot_drisrnywfr/workspace/notes && echo \"- 11-20 00:3x: user OK'd drafts\" >> log.md" }, "content": [{ "type": "text", "text": "" }] } },
            { "type": "text", "text": "Queued #932 and set up the worktree. Before building the unified image viewer, which behavior do you want for large screenshots and tiny icons?" }
        ]
    }));
    stand_in.set_asks("ses_dark", vec![json!({
        "id": "frm_ov", "kind": "question", "session": "ses_dark", "title": "Question",
        "questions": [{
            "key": "q0",
            "title": "Unified image viewer direction",
            "question": "Which viewer layout should replace the lightbox across conversations, the Outputs popover, Work Queue attachments, and the side panel?",
            "options": [
                {
                    "value": "stage",
                    "label": "Stage (floating dark gallery)",
                    "description": "Always-dark scrim with edge chevrons, bottom filmstrip for multi-image galleries, and floating zoom + action pills"
                },
                {
                    "value": "sheet",
                    "label": "Sheet (theme-native Quick Look dialog)",
                    "description": "Centered elevated card matching Kuvo's light and dark themes with zero chrome overlapping the image canvas"
                },
                {
                    "value": "loupe",
                    "label": "Loupe (full-bleed inspector with named thumbnail rail)",
                    "description": "Edge-to-edge toolbar, collapsible left filename rail for 20+ screenshots, and a bottom metadata status bar"
                }
            ],
            "multiple": false, "custom": true, "required": true
        }]
    })]);
}

/// Real conversation with a `#840` work-item reference chip near the bottom, long title, and
/// markdown body (reproducing `.feedback/work-item-popover-dark.png` in light and dark).
fn stage_work_item_hover(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Outputs popover rework & image viewer");
    });
    stand_in.work_item_fixture("wqi_234", json!({
        "owner": "ses_dark",
        "number": 840,
        "title": "Text runs past the right edge instead of wrapping or truncating: question options and step summaries",
        "body": "The user, 11-18 13:53: \"file this view bug\", with the shot below. **What's wrong:** in a question card from a bot (`AskCard`), long option rows and `steps()` summaries overflow instead of wrapping or truncating with an ellipsis.",
        "status": "todo",
        "priority": "normal",
        "labels": ["lbl_design"],
        "assignee": null,
    }), None);
    // (In parentheses, as agents often write it: the chip stands in for them.)
    let reply = "Added. It's now part of the shared text-row fix (#840), for single-line truncation and wrapping options.";
    let start = reply.find("#840").unwrap();
    stand_in.work_queue_mention_fixture(reply, json!([
        { "start": start, "end": start + 4, "number": 840 }
    ]));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_wh_u1", "time": { "created": NOW - 120_000.0 },
        "text": "We had a text overflow problem happening in a couple places, we can add this to the list: it also happened in question prompts' options."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_wh_a1", "time": { "created": NOW - 110_000.0, "completed": NOW - 95_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": "Looking at both overflow sites: the steps-group summary row in entries.rs and the numbered option rows in ask_card.rs both wrapped their text in flex_none containers, which stops GPUI from shrinking or wrapping the text inside its column." }
        ]
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_wh_u2", "time": { "created": NOW - 80_000.0 },
        "text": "Add it to the Work Queue and hand it off so it gets fixed in one shared text-row primitive with before/after screenshots."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_wh_a2", "time": { "created": NOW - 70_000.0, "completed": NOW - 30_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": reply }
        ]
    }));
}

/// A reply naming items inside formatted words: ending and starting bold, italic and struck
/// stretches, in a paragraph and a table's cells, the words round each chip still formatted.
fn stage_reply_formatted(stand_in: &StandIn) {
    use serde_json::json;
    let reply = "**Next: the bot page (#607)**\n\nThen **the sidebar arrow #811**, *#481 comes after* and ~~the old switch #613~~.\n\n\
        | Item | What's wrong |\n|---|---|\n\
        | **Work Queue CPU (#615)** | It keeps a core busy while nothing changes. |\n\
        | **Bot page #607** | Its settings open empty the first time. |\n\
        | **Sidebar arrow (#811)** | It points the wrong way once opened. |\n\
        | **Failed steps** | They don't say why they failed. |";
    // (Items the stand-in has, renumbered.)
    for (id, number, title, status) in [("wqi_234", 607, "Rebuild the bot page", "in-progress"), ("wqi_235", 811, "Fix the sidebar arrow", "todo"), ("wqi_236", 481, "Suggest the next message", "todo"), ("wqi_237", 613, "Switch browsers", "canceled"), ("wqi_238", 615, "Work Queue CPU", "in-progress")] {
        stand_in.work_item_fixture(id, json!({ "owner": "ses_dark", "number": number, "title": title, "status": status }), None);
    }
    let mentions: Vec<_> = reply.match_indices('#').map(|(start, _)| {
        let number: u64 = reply[start + 1..start + 4].parse().expect("a three-figure item");
        json!({ "start": start, "end": start + 4, "number": number })
    }).collect();
    stand_in.work_queue_mention_fixture(reply, json!(mentions));
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "msg_rf_u1", "time": { "created": NOW - 60_000.0 }, "text": "What's left?" }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_rf_a1", "time": { "created": NOW - 50_000.0, "completed": NOW - 30_000.0 },
        "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": reply }]
    }));
}

/// A reply naming Work Queue items: in its words (a chip where it's written) and in a Work Queue
/// step's row, its words in two parts around what it did, the pointer on its first part (its one
/// time, Copy and Quote at its end).
fn stage_reply_items(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = json!("Conversation polish");
    });
    stand_in.work_item_fixture("wqi_234", json!({ "owner": "ses_dark", "number": 954, "title": "Remove slash commands from the desktop app and the box", "status": "in-progress" }), None);
    stand_in.work_item_fixture("wqi_235", json!({ "owner": "ses_dark", "number": 820, "title": "Drop the Worked for line under replies", "status": "done" }), None);
    let first = "I checked #954 first: it's under way, and #820 is done, so the list is clear.";
    let mention = |needle: &str, number: u64| { let start = first.find(needle).unwrap(); json!({ "start": start, "end": start + needle.len(), "number": number }) };
    stand_in.work_queue_mention_fixture(first, json!([mention("#954", 954), mention("#820", 820)]));
    let next = "Moved it to In progress. Next I'll take the composer changes.\n\n- Ready to try on a narrow screen: #237, #238, #239, #240, #241 and #242.";
    let mentions: Vec<_> = (237..=242).zip(next.match_indices('#')).map(|(number, (start, _))| {
        stand_in.work_item_fixture(&format!("wqi_{number}"), json!({ "owner": "ses_dark", "status": "in-review" }), None);
        json!({ "start": start, "end": start + 4, "number": number })
    }).collect();
    stand_in.work_queue_mention_fixture(next, json!(mentions));
    stand_in.add_message("ses_dark", json!({
        "type": "user", "id": "msg_ri_u1", "time": { "created": NOW - 120_000.0 },
        "text": "Where are we on the polish items? Mark the slash commands one as in progress."
    }));
    stand_in.add_message("ses_dark", json!({
        "type": "assistant", "id": "msg_ri_a1", "time": { "created": NOW - 110_000.0, "completed": NOW - 60_000.0 },
        "agent": "build", "finish": "stop",
        "content": [
            { "type": "text", "text": first },
            { "type": "tool", "id": "call_ri_q", "name": "kuvo-browser_queue_update", "state": { "status": "completed", "input": { "item": "#954", "status": "in-progress" } } },
            { "type": "text", "text": next }
        ]
    }));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "msg_ri_end", "time": { "created": NOW - 60_000.0 }, "outcome": "succeeded" }));
}

/// The pointer on a reply's first part.
fn hover_reply(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.hover_row("msg_ri_a1", cx));
    }
}

/// The pointer on that reply: its time, Copy and Quote at its end.
fn hover_formatted(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.hover_row("msg_rf_a1", cx));
    }
}

/// Its Activity heard, a session still asking it.
fn message_lines_asking(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        let bars = view.read(cx).bars().clone();
        bars.update(cx, |bars, cx| bars.read_at_once(cx));
    }
}

/// As [`message_lines_asking`], with the message from another session opened.
fn message_lines_opened(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    message_lines_asking(workspace, window, cx);
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.toggle(kuvo::entries::Fold::Card("ml_mail_in".to_owned(), 0), cx));
    }
}

/// A bot's own conversation with the cases of #5306, #988 and #5050: a session's question, as
/// the box words its news; a send to "Rust box 7.1: …", named by the box's "Sent to …" line; and
/// a send the box refused for its missing text.
fn stage_old_cards(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Kuvo Foreman"));
    let t = |minutes: f64| NOW - minutes * 60_000.0;
    let add = |row: serde_json::Value| stand_in.add_message("ses_dark", row);
    add(json!({ "type": "user", "id": "oc_ask", "time": { "created": t(30.0) },
        "text": "[Session asks] \"Rust box 7.1: updates, install\" in api (address ses_limits) asks (ask codex-question-call_9): Run the migration on staging now? (pick one)\n- Now\n- Wait for the user\nAnswer with answer_ask (answer: a choice's label, or your own words), or tell the user in a line and carry on.",
        "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "“Rust box 7.1: updates, install” asks something" },
            "news": [{ "session": "ses_limits", "title": "Rust box 7.1: updates, install", "status": "asks", "said": "Run the migration on staging now?\n- Now\n- Wait for the user" }] } } }));
    add(json!({ "type": "assistant", "id": "oc_out", "time": { "created": t(20.0), "completed": t(19.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "oc_sent", "name": "kuvo-browser_send_message", "title": "Sent a message", "doing": "Sending a message",
            "sendResult": { "outcome": "sent", "target": "Rust box 7.1: updates, install", "words": "Sent." }, "state": { "status": "completed",
            "input": { "to": "ses_limits", "text": "Wait for the user: they run migrations themselves." },
            "content": [{ "type": "text", "text": "Sent to Rust box 7.1: updates, install. Its answer, if it writes one, comes to you as a message." }] } },
        { "type": "tool", "id": "oc_refused", "name": "kuvo-browser_send_message", "title": "Sent a message", "doing": "Sending a message", "state": { "status": "error",
            "input": { "to": "ses_signup", "message": "Is the sign-up fix merged?" },
            "error": "Say what to write (text)." } },
        { "type": "text", "text": "Told the rate limits session to wait." }
    ] }));
    add(json!({ "type": "idle", "id": "oc_i", "time": { "created": t(19.0) }, "outcome": "succeeded" }));
}

/// A bot's own conversation for `message-lines`: every kind of message to or from another
/// session, bot or group chat, beside your message and its replies to you.
fn stage_message_lines(stand_in: &StandIn) {
    use serde_json::json;
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Kuvo Foreman"));
    let t = |minutes: f64| NOW - minutes * 60_000.0;
    let idle = |id: &str, at: f64| json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
    let add = |row: serde_json::Value| stand_in.add_message("ses_dark", row);
    // Yours, and its reply to you.
    add(json!({ "type": "user", "id": "ml_you", "time": { "created": t(40.0) }, "text": "How's the VPS plan going?" }));
    add(json!({ "type": "assistant", "id": "ml_reply", "time": { "created": t(39.5), "completed": t(39.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "text", "text": "I took it to the Kuvo VPS Setup chat with VPS Manager; I'll bring back what we agree." }] }));
    add(idle("ml_i0", t(39.0)));
    // A group's new lines, and its answer posted there.
    let said = "User: Here's the plan for the VPS. What do you two think?\n\nVPS Manager: I'd start with DNS: Bitwarden needs its own DNS-only record, or a wildcard hands out the server's real address.";
    add(json!({ "type": "user", "id": "ml_group_in", "time": { "created": t(31.0) },
        "text": format!("[Group chat \"Kuvo VPS Setup\", with the user, VPS Manager and you.]\n\n{said}"),
        "metadata": { "kuvo": { "news": [{ "title": "Kuvo VPS Setup", "said": said, "group": "grp_launch" }] } } }));
    add(json!({ "type": "assistant", "id": "ml_group_out", "time": { "created": t(30.5), "completed": t(30.0) }, "agent": "build", "finish": "stop",
        "metadata": { "kuvo": { "posted": { "group": "grp_launch", "title": "Kuvo VPS Setup" } } },
        "content": [{ "type": "text", "text": "Plan for the VPS side, in the order I'd do it:\n\n1. **DNS.** Give Bitwarden its own DNS-only record, as &VPS Manager says.\n2. **Hardening.** Cloudflare in front of `link` and `api` with Full (strict).\n3. **Website move.** From Vercel to the server, with GA4.\n\nWhat I need from you: the go for step 1." }] }));
    add(idle("ml_i1", t(30.0)));
    // A message from another session.
    add(json!({ "type": "user", "id": "ml_mail_in", "time": { "created": t(24.0) },
        "text": "[From &Check the other forms] The profile form has the same bug.",
        "metadata": { "kuvo": { "parts": { "words": "The profile form has the same bug: `Profile.tsx` calls `reset(profile)` on any error, so a taken username clears it too.\n\nI left it alone; it's yours if you want it in the same fix.", "mail": { "name": "Check the other forms", "session": "ses_sub" } } } } }));
    // Its message to a session, which waited for the answer; and a session it started with a task.
    add(json!({ "type": "assistant", "id": "ml_out", "time": { "created": t(23.5), "completed": t(22.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "ml_send", "name": "kuvo-browser_send_message", "title": "Sent a message", "doing": "Sending a message",
            "sendResult": { "outcome": "sent", "target": "&Release helper (ses_rel)", "words": "Sent." },
            "sendReply": { "from": "Release helper", "text": "Both builds are green and notarized. Good to tag when ready." }, "state": { "status": "completed",
            "input": { "to": "&Release helper (ses_rel)", "wait": true, "text": "Is beta.55 green on macOS and Linux?" },
            "content": [{ "type": "text", "text": "Release helper answered:\n\nBoth builds are green and notarized. Good to tag when ready." }] } },
        { "type": "tool", "id": "ml_start", "name": "kuvo-browser_start_session", "title": "Started a session", "doing": "Starting a session",
            "startedSession": { "session": "ses_signup", "title": "Profile form fix", "computer": { "id": "here", "name": "Studio" } },
            "state": { "status": "completed", "input": { "task": "Fix the profile form the same way: keep what was typed when the server turns it down." },
            "content": [{ "type": "text", "text": "Started a session. It's on it now." }] } },
        { "type": "text", "text": "Both forms are covered now, and beta.55 is green." }
    ] }));
    add(idle("ml_i2", t(22.0)));
    // A session it started, finished; another asking it, still waiting; and a wake-up of its own.
    add(json!({ "type": "user", "id": "ml_news", "time": { "created": t(12.0) },
        "text": "[Session finished] \"Profile form fix\" (address ses_signup):\nThe profile form keeps what was typed; its test fails on main and passes with the fix.",
        "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "“Profile form fix” finished" },
            "news": [{ "session": "ses_signup", "title": "Profile form fix", "status": "finished", "said": "The profile form keeps what was typed; its test fails on main and passes with the fix." }] } } }));
    add(json!({ "type": "user", "id": "ml_ask", "time": { "created": t(9.0) },
        "text": "[Session asks] \"Rate limits per API key\" (address ses_limits): The fix adds a column. Run the migration on staging now, or wait for the user?",
        "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "“Rate limits per API key” asks" },
            "news": [{ "session": "ses_limits", "title": "Rate limits per API key", "status": "asks", "said": "The fix adds a column. Run the migration on the staging database now, or wait for the user?" }] } } }));
    stand_in.set_background("ses_dark", json!({ "activity": { "working": 0, "asking": 1, "sessions": [{ "session": "ses_limits", "title": "Rate limits per API key", "state": "asking", "asking": { "messageID": "ml_ask" } }] } }), &[]);
    // Its answer to another session's question, the session named by its box on the step.
    add(json!({ "type": "assistant", "id": "ml_answer", "time": { "created": t(7.0), "completed": t(6.5) }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "ml_answer_ask", "name": "kuvo-browser_answer_ask", "title": "Answered a session", "doing": "Answering a session",
            "answeredSession": { "session": "ses_copy", "title": "Pricing page copy", "computer": { "id": "here", "name": "Studio" } },
            "state": { "status": "completed", "input": { "session": "Pricing page copy", "ask": "ask_1", "answer": "Keep the yearly price first, as the brief says.", "reason": "The brief settles it." },
            "content": [{ "type": "text", "text": "Answered." }] } }
    ] }));
    add(json!({ "type": "user", "id": "ml_wake", "time": { "created": t(5.0) },
        "text": "[Wake-up] Check the VPS chat: if the user gave the go for step 1, start it.",
        "metadata": { "kuvo": { "wake": { "summary": "Check the VPS chat", "note": "Check the VPS chat: if the user gave the go for step 1, start it." } } } }));
    add(json!({ "type": "assistant", "id": "ml_last", "time": { "created": t(4.5), "completed": t(4.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "text", "text": "No go for step 1 yet, and the rate limits session waits on a migration call. I'll look again after lunch." }] }));
    add(idle("ml_i3", t(4.0)));
}

/// The usage limit's row opened to the agent's own words (#5631).
fn limit_opened(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| view.toggle(kuvo::entries::Fold::Group("limit-msg_lim_i".to_owned()), cx));
    }
}

fn agent_letters(workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = workspace.conversation() {
        view.update(cx, |view, cx| {
            view.toggle(kuvo::entries::Fold::Card("msg_s3a".to_owned(), 0), cx);
            let at = view.entries().iter().position(|entry| entry.key() == "msg_s3a").unwrap_or(0);
            view.list().list_state().scroll_to(gpui::ListOffset { item_ix: at.saturating_sub(2), offset_in_item: gpui::px(0.) });
        });
    }
}

fn select_paragraph(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    select(workspace, "into the success path", "under the email field?", window, cx);
}

fn select_code(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    select(workspace, "reset();", "error.message", window, cx);
}

fn select_across(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    select(workspace, "keeps what was typed", "the email field. The sign-up", window, cx);
}

fn reveal_drag_anchor(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    // The drag starts in an older turn. Bring its text into the transcript viewport
    // before looking up screen coordinates, even when newer cards fill the bottom.
    let view = workspace.conversation().expect("the conversation").read(cx);
    let item_ix = view.units().iter().position(|(_, units)| units.iter().any(|unit| unit.text.contains("Moving")))
        .expect("the conversation has the drag anchor");
    let list = view.list().list_state();
    list.pause_following_tail();
    list.scroll_to(gpui::ListOffset { item_ix, offset_in_item: px(0.) });
}

/// Where `needle` (its start, or its end) shows in the open conversation.
fn spot_of(workspace: &Workspace, needle: &str, end: bool, cx: &gpui::App) -> gpui::Point<gpui::Pixels> {
    let view = workspace.conversation().expect("a conversation").read(cx);
    view.units()
        .iter()
        .flat_map(|(row, units)| units.iter().map(move |unit| (row, unit)))
        .find_map(|(row, unit)| {
            let at = unit.text.find(needle)? + if end { needle.len() } else { 0 };
            view.selection().point_for(&kuvo_ui::selection::UnitId { row: row.clone(), path: unit.path.clone() }, at)
        })
        .unwrap_or_else(|| panic!("{needle:?} isn't drawn"))
}

fn ring_card(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.show_card(0, cx));
}

fn first_card_refreshing(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(0, cx);
        rings.hold_refreshing(cx);
    });
}

fn rings_more(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.show_more(cx));
}

fn rings_more_card(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_more(cx);
        rings.show_card(4, cx);
    });
}

/// Claude's two plans, $20 (the second, not the ring's) selected.
fn ring_card_second(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(0, cx);
        rings.select_account("claude#twenty".into(), cx);
    });
}

/// Claude's two plans, the pointer on $20's line: its pin in sight.
fn ring_card_pin_pointed(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(0, cx);
        rings.point_at_plan("claude#twenty".into(), cx);
    });
}

/// Claude's card open at Max, then $20 pinned to the ring (saved, or waiting where the stand-in
/// holds pins).
fn ring_card_pin_twenty(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(0, cx);
        // (Open at Max, as its first frame has it, before $20 is pinned.)
        rings.select_account("claude#max".into(), cx);
        rings.pin("claude".into(), "claude".into(), Some("claude#twenty".into()), cx);
    });
}

/// Claude's three plans, the one whose week is used up pinned to the ring.
fn ring_card_pin_week(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(0, cx);
        rings.pin("claude".into(), "claude".into(), Some("claude#mini-local".into()), cx);
    });
}

/// Claude's three plans, the one on devbox (not read yet) selected.
fn ring_card_not_read(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(0, cx);
        rings.select_account("claude#devbox".into(), cx);
    });
}

fn ring_pinned(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.pin_card(1, cx));
}

fn ring_card_1(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.show_card(1, cx));
}

fn ring_card_2(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.show_card(2, cx));
}

fn ring_card_3(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.show_card(3, cx));
}

fn ring_card_4(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| rings.show_card(4, cx));
}

/// Codex's card, its ↻ turning while the box reads the limits again.
fn ring_card_refreshing(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(1, cx);
        rings.hold_refreshing(cx);
    });
}

/// Codex's card asking before a reset is used.
fn ring_card_confirm(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.rings().update(cx, |rings, cx| {
        rings.show_card(1, cx);
        rings.ask_reset("codex#pro".into(), cx);
    });
}

/// The sub-sessions the `subs-` screens show: three under the webhook test's session (a subagent,
/// a side chat and a session it started) and one under a chat's, in the state the screen names.
fn stage_subs(stand_in: &StandIn, slug: &str) {
    let ago = |minutes: f64| NOW - minutes * 60_000.;
    let lead = "ses_webhook";
    stand_in.share_setup_lists();
    stand_in.add_sub_session(lead, "ses_sub_retry", "Sign the webhook retries", ago(60.), serde_json::json!({}));
    stand_in.add_sub_session(lead, "ses_sub_side", "Why a queue and not a timer?", ago(80.), serde_json::json!({ "kind": "hidden", "sideOf": lead }));
    stand_in.add_sub_session(lead, "ses_sub_load", "Write the load test", ago(90.), serde_json::json!({}));
    stand_in.add_sub_session("ses_recipes", "ses_sub_recipe", "Compare two lasagne recipes", ago(200.), serde_json::json!({}));
    if slug.contains("twelve") {
        for (ix, title) in ["Count requests in Redis", "Read the retry header", "Log every dropped call", "Name the error codes", "Check the time zones", "Try it with no network", "Add the missing index", "Tidy the test names", "Update the API guide"].iter().enumerate() {
            stand_in.add_sub_session(lead, &format!("ses_sub_more{ix}"), title, ago(100. + ix as f64), serde_json::json!({}));
        }
    }
    let busy = |id: &str| stand_in.set_facts(id, |facts| facts["running"] = serde_json::json!(true));
    match slug {
        "subs-working" | "subs-unfolded" | "subs-unfolded-pointer" | "subs-narrow-unfolded" => busy("ses_sub_retry"),
        "subs-crowded" => crowd(stand_in),
        "subs-full" | "subs-full-thirty" => full(stand_in),
        "subs-waiting" => stand_in.set_facts("ses_sub_retry", |facts| facts["asked"] = serde_json::json!(ago(4.))),
        "subs-reply" => stand_in.unread("ses_sub_retry", ago(4.)),
        "subs-pinned" | "subs-pinned-pointer" => stand_in.set_facts(lead, |facts| facts["pinned"] = serde_json::json!(true)),
        _ => {}
    }
}

/// A busy day's list, as the drawing has it: twenty-odd rows, some of them over sub-sessions of
/// their own, one of those at work and one a session started there.
fn crowd(stand_in: &StandIn) {
    let ago = |hours: f64| NOW - hours * 3_600_000.;
    let row = |id: &str, project: &str, title: &str, hours: f64, more: serde_json::Value| {
        let folder = format!("/Users/sam/Projects/{project}");
        let mut facts = serde_json::json!({ "kind": "project", "project": folder, "directory": folder });
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        stand_in.add_sub_session("ses_webhook", id, title, ago(hours), facts);
    };
    let none = || serde_json::json!({});
    row("ses_price", "website", "Redesign the pricing page", 2., serde_json::json!({ "pinned": true }));
    row("ses_home", "website", "Cut the home page’s load time in half", 24., none());
    for (ix, title) in ["Move the pictures to one folder", "Tidy the footer links", "Try a wider layout", "Fix the broken anchors"].iter().enumerate() {
        row(&format!("ses_site{ix}"), "website", title, 100. + ix as f64, none());
    }
    row("ses_billing", "api", "Move every customer to the new billing plan", 2., none());
    row("ses_database", "api", "Upgrade the database to version 18", 48., serde_json::json!({ "pinned": true }));
    row("ses_error", "api", "Return a clear error when a key runs out", 0.1, serde_json::json!({ "running": true }));
    row("ses_crash", "mobile", "Crash when a photo is shared twice", 0.7, none());
    row("ses_drafts", "mobile", "Offline drafts for messages", 24., none());
    row("ses_tablet", "mobile", "Tablet layout for the inbox", 96., none());
    stand_in.unread("ses_crash", ago(0.7));
    stand_in.add_sub_session("ses_dark", "ses_sub_posts", "Check every page in the dark", ago(1.), serde_json::json!({ "running": true }));
    stand_in.add_sub_session("ses_price", "ses_sub_plans", "Compare three plan layouts", ago(2.), none());
    row("ses_sub_customers", "api", "List the customers on the old plan", 1., serde_json::json!({ "line": ["ses_billing"] }));
}

/// The crowded list with more of everything: more projects, a session with one sub-session and one
/// with thirty, one at work, two that wait on you, new replies, and titles longer than the sidebar.
fn full(stand_in: &StandIn) {
    crowd(stand_in);
    let ago = |hours: f64| NOW - hours * 3_600_000.;
    let tasks = [
        "Count requests in Redis", "Read the retry header", "Log every dropped call", "Name the error codes", "Check the time zones",
        "Try it with no network", "Add the missing index", "Tidy the test names", "Update the API guide",
        "Compare how three other payment services sign, retry and give up on a webhook that never answers",
    ];
    for ix in 0..27 {
        let at_work = ix == 3;
        stand_in.add_sub_session("ses_webhook", &format!("ses_full{ix}"), tasks[ix % tasks.len()], ago(3. + ix as f64), serde_json::json!({ "running": at_work }));
    }
    for (project, name, titles) in [
        ("payments", "Payments", ["Send a receipt after each payment", "Refund a half-used month and say on the invoice how the amount was worked out"]),
        ("docs", "Docs", ["Rewrite the quick start", "Check every link"]),
        ("infra", "Infra", ["Move the backups to another region", "Rotate the old keys"]),
        ("design", "Design", ["Icons for the new menu", "Colours that read well in the dark"]),
    ] {
        let folder = format!("/Users/sam/Projects/{project}");
        stand_in.add_project(&folder, name);
        for (ix, title) in titles.iter().enumerate() {
            stand_in.add_sub_session("ses_webhook", &format!("ses_{project}{ix}"), title, ago(5. + 20. * ix as f64), serde_json::json!({ "kind": "project", "project": folder, "directory": folder }));
        }
        stand_in.add_sub_session(&format!("ses_{project}1"), &format!("ses_{project}_sub"), "Look for what’s there already", ago(26.), serde_json::json!({}));
    }
    // One a session started waits on you (on top, in Needs You), and a subagent of another.
    let docs = "/Users/sam/Projects/docs";
    stand_in.add_sub_session("ses_docs0", "ses_docs_ask", "Pick the first example", ago(0.2), serde_json::json!({ "kind": "project", "project": docs, "directory": docs, "line": ["ses_docs0"], "asked": ago(0.2) }));
    stand_in.set_facts("ses_infra_sub", |facts| facts["asked"] = serde_json::json!(ago(0.3)));
    stand_in.unread("ses_design_sub", ago(1.));
}
fn subs_all(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_subs("ses_webhook", cx);
    workspace.show_all_subs("ses_webhook", cx);
}
fn subs_pointer(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { rest_on(workspace, "ses_webhook", cx) }
fn subs_unfolded(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { workspace.toggle_subs("ses_webhook", cx) }
fn subs_signup(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { workspace.toggle_subs("ses_signup", cx) }
fn subs_chat(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) { workspace.toggle_subs("ses_recipes", cx) }
fn subs_unfolded_pointer(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    subs_unfolded(workspace, window, cx);
    subs_pointer(workspace, window, cx);
}
fn subs_keyboard(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    while workspace.walked() != Some("session-project:ses_webhook") {
        workspace.walk(1, window, cx);
    }
}

fn session_menu_row_hover(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.pin_session("ses_recipes", true, cx);
    workspace.set_hovered_row(Some("session-project:ses_dark".into()), cx);
}

fn session_menu_title_menu(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let menu = workspace.open_title_menu("ses_dark", window, cx);
    workspace.session_menu().title_menu.clone().open(menu, window, cx);
}

fn session_menu_rename(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.start_rename("ses_dark", kuvo::session_menu::PopoverAnchor::Row("session-project:ses_dark".into()), window, cx);
}

fn session_menu_delete_worktree(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.trigger_session_action("ses_dark", "delete", kuvo::session_menu::PopoverAnchor::Row("session-project:ses_dark".into()), window, cx);
}

fn session_menu_pinned(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.pin_session("ses_dark", true, cx);
}

/// What's archived in the "archived-" screens: some by hand, one from last month by Kuvo itself.
fn archived_setup(stand_in: &StandIn, slug: &str) {
    let ago = |hours: f64| NOW - hours * 3_600_000.;
    let row = |id: &str, project: &str, title: &str, hours: f64| {
        let folder = format!("/Users/sam/Projects/{project}");
        stand_in.add_sub_session("ses_webhook", id, title, ago(hours), serde_json::json!({ "kind": "project", "project": folder, "directory": folder, "archived": true }));
    };
    match slug {
        "archived-none" | "archived-undo" => return,
        "archived-last-gone" => return stand_in.set_facts("ses_dark", |facts| facts["archived"] = serde_json::json!(true)),
        _ => {}
    }
    row("ses_lost", "website", "Checkout totals", 31. * 24.);
    row("ses_footer", "website", "Tidy the footer links", 60.);
    row("ses_keys", "api", "Rotate the signing keys", 90.);
    stand_in.add_message("ses_lost", serde_json::json!({ "id": "msg_lost", "type": "user", "text": "The checkout totals round the wrong way in Norway. Can you see why?", "time": { "created": ago(31. * 24.) } }));
    stand_in.set_facts("ses_signup", |facts| facts["title"] = serde_json::json!("Checkout sign-up"));
    stand_in.add_message("ses_webhook", serde_json::json!({ "id": "msg_norway", "type": "user", "text": "Do the calls from Norway count too?", "time": { "created": ago(1.) } }));
    stand_in.set_facts("ses_recipes", |facts| facts["archived"] = serde_json::json!(true));
    if slug == "archived-many" {
        for n in 0..2_000 {
            row(&format!("ses_old{n}"), if n % 3 == 0 { "api" } else { "website" }, ["Try a wider layout", "Move the pictures to one folder", "Fix the broken anchors", "Name the error codes"][n % 4], 100. + n as f64);
        }
    }
    if slug.ends_with("away") {
        stand_in.share_setup_lists();
        let devbox = stand_in.peer_box("key_devbox").expect("devbox");
        devbox.set_facts("ses_invoices", |facts| facts["archived"] = serde_json::json!(true));
        stand_in.setup_away("key_devbox", ago(2.), false);
    }
}

fn archived_opened(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
}

fn archived_narrow(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.toggle_sidebar(window, cx);
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
}

fn archived_by_keys(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
}

fn archived_pointed(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
    workspace.set_hovered_row(Some("session-archived-project:ses_footer".into()), cx);
}

fn archived_away(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
    workspace.archive_session("ses_invoices", false, window, cx);
}

fn archived_undo(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.archive_session("ses_dark", true, window, cx);
}

fn archived_last_gone(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
    workspace.archive_session("ses_dark", false, window, cx);
}

fn session_menu_archived(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.archive_session("ses_dark", true, window, cx);
    workspace.archive_session("ses_recipes", true, window, cx);
    workspace.open_sessions_page(kuvo::workspace::SessionsPage::Archived, window, cx);
    workspace.set_hovered_row(Some("session-archived-project:ses_dark".into()), cx);
}

/// Sends what a person does with the mouse through the window, as the platform would.
fn mouse(window: &mut Window, cx: &mut gpui::App, event: gpui::PlatformInput) {
    window.dispatch_event(event, cx);
}

/// Where the Sessions sidebar's Projects heading is drawn in the stand-in (the add-project shot).
const PROJECTS_Y: f32 = 237.;

/// The live case of #5250: thinking, its answer and a command; thinking and two more; a closing
/// line. Every part as the box writes it once the turn has ended.
fn thinking_replies(stand_in: &StandIn) {
    use serde_json::json;
    let at = |ago: f64| NOW - ago * 1_000.0;
    let thought = |text: &str, ago: f64| json!({ "type": "reasoning", "text": text, "time": { "created": at(ago), "streamed": at(ago), "completed": at(ago - 2.0) } });
    let command = |id: &str, command: &str, out: &str| json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "completed", "input": { "command": command }, "content": [{ "type": "text", "text": out }] } });
    let step = |id: &str, ago: f64, content: serde_json::Value| json!({ "type": "assistant", "id": id, "time": { "created": at(ago), "completed": at(ago - 5.0) }, "agent": "build", "finish": "tool-calls", "content": content });
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Tracking OpenUsage"));
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u1", "time": { "created": at(90.0) }, "text": "Do we still need to track OpenUsage?" }));
    stand_in.add_message("ses_dark", step("a", 80.0, json!([
        thought("Checking what still comes from OpenUsage.", 80.0),
        { "type": "text", "text": "No, only the price feed needs attention: Kuvo's cost numbers come from a file fetched from OpenUsage's website, so I filed #5249 for Kuvo to own the price data." },
        command("t1", "grep -rn openusage box/crates/kuvo_services/src", "usage/prices.rs:12: const FEED"),
    ])));
    stand_in.add_message("ses_dark", step("b", 60.0, json!([
        thought("Now the weekly check.", 60.0),
        command("t2", "kuvo wakes cancel weekly-upstreams", "Canceled."),
        command("t3", "kuvo wakes add --every monday weekly-upstreams", "Next: Monday 7 December, 10:00."),
    ])));
    stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "c", "time": { "created": at(40.0), "completed": at(38.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "text", "text": "The weekly check now covers only the integration servers and the build tools, starting Monday 7 December." },
    ] }));
}

/// The long message in a conversation (`long_messages`) shown whole: what was pasted in it, or its
/// words with nothing pasted.
fn long_message_open(workspace: &mut Workspace, top: bool, cx: &mut Context<Workspace>) {
    let Some(view) = workspace.conversation() else { return };
    view.update(cx, |view, cx| {
        let typed = view.entries().iter().any(|entry| matches!(entry, kuvo::entries::Entry::Message(message) if matches!(&**message, kuvo_box::messages::Message::User(user) if user.id == "msg_lm3" && user.parts().pasted.is_empty())));
        view.toggle(kuvo::entries::Fold::Said("msg_lm3".to_owned(), if typed { usize::MAX } else { 0 }), cx);
        if top {
            let at = view.entries().iter().position(|entry| entry.key() == "msg_lm3").unwrap_or(0);
            let list = view.list().list_state();
            list.pause_following_tail();
            list.scroll_to(gpui::ListOffset { item_ix: at.saturating_sub(1), offset_in_item: px(0.) });
        }
    });
}

/// Its paste shown whole, from its start.
fn long_message_whole(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    long_message_open(workspace, true, cx);
}

/// Shown whole, at its end (its Show less).
fn long_message_whole_end(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    long_message_open(workspace, false, cx);
}

/// A short message, a reply, a long one (`typed`: 21 lines written; else a line written and a
/// 150-line log pasted under it, marked as pasted), and the reply to it.
fn long_messages(stand_in: &StandIn, typed: bool) {
    let t = NOW - 20.0 * 60_000.;
    let user = |id: &str, at: f64, words: &str, pasted: serde_json::Value| {
        let mut parts = serde_json::json!({ "words": words });
        if !pasted.is_null() {
            parts["pasted"] = pasted;
        }
        serde_json::json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "metadata": { "kuvo": { "parts": parts } } })
    };
    let reply = |id: &str, at: f64, words: &str| serde_json::json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 20_000. }, "agent": "build", "model": { "providerID": "anthropic", "id": "claude-opus-5-5" }, "finish": "stop", "content": [{ "type": "text", "text": words }] });
    stand_in.add_message("ses_webhook", user("msg_lm1", t, "The retry test failed again on the build machine overnight. Can you see why?", serde_json::Value::Null));
    stand_in.add_message("ses_webhook", reply("msg_lm2", t + 1000., "It passes here every time. Could you paste what the machine logged around 3am? I suspect it slept through the retry window."));
    if typed {
        let words = (1..=21).map(|n| format!("{n}. The retry waits 30 seconds, then asks again; the test gives it 45 seconds in all.")).collect::<Vec<_>>().join("\n");
        stand_in.add_message("ses_webhook", user("msg_lm3", t + 60_000., &words, serde_json::Value::Null));
    } else {
        let mut log = String::new();
        let mut minute = 0u32;
        for n in 0..150u32 {
            minute += 3 + (n * 13) % 7;
            let (h, m, s) = (minute / 60 % 24, minute % 60, (n * 17) % 60);
            let line = match n % 5 {
                0 | 3 => format!("2026-11-30 {h:02}:{m:02}:{s:02} +0300 Wake Requests        [process=mDNSResponder request=Maintenance deltaSecs={} wakeAt=2026-11-30 {h:02}:{:02}:00]", 3200 + (n * 7) % 40, (m + 54) % 60),
                1 => format!("2026-11-30 {h:02}:{m:02}:{s:02} +0300 Assertions           PID 63931(Microsoft Edge) Created NoDisplaySleepAssertion \"Video Wake Lock\" 00:00:00 id:0x0x{:x} [System: PrevIdle DeclUser kDisp]", 0x5000a0000u64 + n as u64),
                2 => format!("2026-11-30 {h:02}:{m:02}:{s:02} +0300 Assertions           PID 63931(Microsoft Edge) Released NoDisplaySleepAssertion \"Video Wake Lock\" 00:00:0{} id:0x0x{:x} [System: PrevIdle DeclUser kDisp]", n % 9, 0x5000a0000u64 + n as u64),
                _ => format!("2026-11-30 {h:02}:{m:02}:{s:02} +0300 DarkWake             DarkWake from Deep Idle [CDNP] : due to EC.RTC (Alarm)/Maintenance Using AC (Charge:100%) {}s", 30 + n % 25),
            };
            log.push_str(&line);
            log.push('\n');
        }
        let lead = "Here's pmset -g log from the build machine, last night:\n\n";
        let words = format!("{lead}{}", log.trim_end());
        stand_in.add_message("ses_webhook", user("msg_lm3", t + 60_000., &words, serde_json::json!([{ "start": lead.len(), "end": words.len() }])));
    }
    stand_in.add_message("ses_webhook", reply("msg_lm4", t + 61_000., "That's it: the machine goes into DarkWake for maintenance every hour, and the retry's 30-second timer is suspended while it sleeps, so the retry fires late and the test's 45-second deadline passes. I'll make the test's clock a fake one, so sleep can't move it."));
}

/// `session` at work, its agent's own to-do tool a step of its reply like any other, as its box
/// keeps it: the first of its last reply where that one still runs, else of a new reply to `asked`.
fn own_todo(stand_in: &StandIn, session: &str, asked: Option<&str>) {
    use serde_json::json;
    stand_in.set_running(session, true);
    let todo = json!({ "type": "tool", "id": "call_own_todo", "name": "todowrite", "state": { "status": "completed", "input": { "todos": [
        { "content": "Reproduce the wiped form", "status": "completed", "activeForm": "Reproducing the wiped form" },
        { "content": "Keep the typed fields on a taken email", "status": "in_progress", "activeForm": "Keeping the typed fields" },
        { "content": "Run the sign-up tests", "status": "pending", "activeForm": "Running the sign-up tests" },
    ] }, "output": "Todos have been modified successfully." } });
    let Some(asked) = asked else {
        let Some(mut last) = stand_in.messages_of(session).into_iter().rev().find(|message| message["type"] == "assistant") else { return };
        if let Some(content) = last["content"].as_array_mut() {
            content.insert(0, todo);
        }
        stand_in.replace_message(session, last);
        return;
    };
    stand_in.add_message(session, json!({ "type": "user", "id": "msg_own_ask", "time": { "created": NOW - 60_000. }, "text": asked }));
    stand_in.add_message(session, json!({ "type": "assistant", "id": "msg_own_todo", "time": { "created": NOW - 55_000. }, "agent": "build", "content": [
        todo,
        { "type": "tool", "id": "call_own_read", "name": "read", "state": { "status": "completed", "input": { "filePath": "web/src/signup/Form.tsx" } } },
        { "type": "text", "text": "The form resets before the server answers. Moving the reset into the success path." },
        { "type": "tool", "id": "call_own_test", "name": "bash", "state": { "status": "running", "input": { "command": "npm test -- signup" } } },
    ] }));
}

// Several rows can apply to one screen. Run them in order so specific fixtures
// can override shared defaults. The closures borrow the same stand-in.
macro_rules! setup_screens {
    ($slug:expr; $($names:pat $(if $guard:expr)? => $setup:expr),* $(,)?) => {{
        let rows: &[(bool, &dyn Fn() -> anyhow::Result<()>)] = &[
            $((matches!($slug, $names $(if $guard)?), &|| { $setup; Ok(()) })),*
        ];
        for (applies, setup) in rows {
            if *applies {
                setup()?;
            }
        }
    }};
}

/// With `SHOTS_MATERIALS`, the bots are made of each material in turn; the ones `SHOTS_BLACK`
/// and `SHOTS_WHITE` name (`bot_mira,bot_docs:plush`) are black or white.
fn mix_materials(stand_in: &StandIn) {
    for (named, color) in [("SHOTS_BLACK", "black"), ("SHOTS_WHITE", "white")] {
        for bot in std::env::var(named).unwrap_or_default().split(',') {
            let (id, material) = bot.split_once(':').map_or((bot, None), |(id, material)| (id, Some(material)));
            stand_in.paint(id, color, material);
        }
    }
    if std::env::var_os("SHOTS_MATERIALS").is_some() {
        stand_in.mix_materials();
    }
}

fn screens(only: &[String]) -> impl Iterator<Item = &'static Screen> + '_ {
    SCREENS.iter().chain(project_starts::SCREENS).chain(reasons::SCREENS).filter(move |screen| only.is_empty() || only.iter().any(|slug| slug == screen.slug))
}

#[test]
fn every_shot_name_resolves() {
    assert_eq!(screens(&[]).count(), SCREENS.len() + project_starts::SCREENS.len() + reasons::SCREENS.len());
    for screen in SCREENS.iter().chain(project_starts::SCREENS).chain(reasons::SCREENS) {
        let only = [screen.slug.to_owned()];
        let mut found = screens(&only);
        assert!(std::ptr::eq(found.next().unwrap(), screen), "{}", screen.slug);
        assert!(found.next().is_none());
    }
    assert!(screens(&["unknown-shot".into()]).next().is_none());
}

/// What waits over the message box in an `asking-over-…` screen: questions, and messages.
fn stage_over(stand_in: &StandIn, slug: &str) {
    use serde_json::json;
    let (session, waiting) = match slug {
        "asking-over-one-folded" | "asking-over-focus-folded" => ("ses_limits", 0),
        "asking-over-waiting-folded" => ("ses_limits", 1),
        "asking-over-six-folded" => ("ses_limits", 6),
        "asking-over-side-folded" => {
            stand_in.add_side_chat_example("ses_signup", "ses_side_shot", NOW - 600_000., false, None);
            ("ses_side_shot", 1)
        }
        "asking-over-limit-folded" => {
            stand_in.usage_limit("ses_dark", "waiting", NOW);
            ("ses_dark", 0)
        }
        _ => ("ses_limits", 2),
    };
    let ask = |id: &str| {
        let mut ask = kuvo::stand_in::redis_permission();
        (ask["id"], ask["session"]) = (json!(id), json!(session));
        ask
    };
    let mut asks = vec![ask(&format!("per_{slug}"))];
    if matches!(slug, "asking-over-several-folded" | "asking-over-narrow-folded") {
        asks[0]["title"] = json!("Run this command in the folder of the other project?");
        asks[0]["command"] = json!("npm install ioredis@5 --save && npm run build --workspace=packages/limits -- --watch=false && npm test -- limits");
        asks.extend([ask("per_push"), ask("per_test")]);
    }
    stand_in.set_asks(session, asks);
    let words = ["Then add the limits to the docs", "And tell me which keys would have been over it last week", "Run the browser tests", "Add a changelog entry", "Make a screenshot of the result", "Send the review summary"];
    if waiting > 0 {
        stand_in.set_queue(session, words.iter().take(waiting).enumerate().map(|(index, text)| {
            json!({ "id": format!("msg_over{index}"), "words": text, "files": [], "from": null, "delivery": "queue", "on": "engine", "held": false })
        }).collect());
    }
}

/// A question in a low window; one whose text is long, in a large and a low one; and a long
/// title.
fn stage_question(stand_in: &StandIn, slug: &str) {
    use serde_json::json;
    let mut ask = kuvo::stand_in::cms_question();
    let posts: Vec<String> = (1..=14).map(|n| format!("{n}. Posts from {}: {} of them are still linked from other sites, and search engines send most of their readers to the old address.", 2010 + n, n * 7)).collect();
    let long = format!("The blog has 214 posts, and the CMS gives each one a new address.\n\n{}\n\nShould the old URLs keep working once they move?", posts.join("\n"));
    if slug.starts_with("question-long") {
        ask["questions"][0]["question"] = json!(long);
    } else if slug.starts_with("question-title") {
        ask = kuvo::stand_in::redis_permission();
        (ask["session"], ask["title"]) = (json!("ses_cms"), json!(long));
    }
    stand_in.set_asks("ses_cms", vec![ask]);
}

/// The state of Storage a `storage-…` screen shows.
fn storage_state(slug: &str) -> Storage {
    let name = slug.trim_start_matches("storage-");
    let state = [
        ("measuring", Storage::Measuring),
        ("almost-full", Storage::AlmostFull),
        ("putting-away", Storage::PuttingAway),
        ("put-away", Storage::PutAway),
        ("some-stayed", Storage::SomeStayed),
        ("nothing", Storage::NothingToClear),
        ("more-kinds", Storage::MoreKinds),
        ("alone", Storage::Alone),
        ("unread", Storage::Unread),
    ];
    state.into_iter().find(|(begins, _)| name.starts_with(begins)).map_or(Storage::Usual, |(_, state)| state)
}

fn main() -> anyhow::Result<()> {
    // (A screen set up as no test does may meet drift from the box: each is drawn, and the run
    // fails once they all are, naming each screen that drew what the box can't send.)
    StandIn::drift_said_only();
    let mut drifted: Vec<(&str, Vec<String>)> = Vec::new();
    let mut said = 0;
    let only: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../shots");
    std::fs::create_dir_all(&out)?;
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), gpui_platform::current_headless_renderer);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        // Drawn as on a Mac, which asks Touch ID or its password before what lets something use
        // what's yours more (never asked here: nothing is pressed).
        cx.set_global(kuvo::confirm_you::ConfirmYou(std::sync::Arc::new(|_: &str| false)));
        bind_keys(cx);
        if only.iter().any(|slug| chrome_frame(slug).is_some()) {
            kuvo::app_menu::init(cx);
        }
    });
    // Each screen in light and dark, or, with SHOTS_THEMES (`paper,dusk`), in each theme named
    // (`screens-<screen>-<theme>.png`).
    let themes: Vec<(Appearance, Option<&'static str>)> = match std::env::var("SHOTS_THEMES") {
        Ok(ids) => ids.split(',').map(|id| kuvo_ui::theme::built_in(id.trim()).map(|theme| (theme.appearance, Some(theme.id))).ok_or_else(|| anyhow::anyhow!("SHOTS_THEMES: no theme {id:?}"))).collect::<anyhow::Result<_>>()?,
        Err(_) => vec![(Appearance::Light, None), (Appearance::Dark, None)],
    };
    for screen in screens(&only) {
        for (appearance, theme) in themes.iter().copied() {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            cx.update(|cx| cx.set_global(chrome_frame(screen.slug).unwrap_or(kuvo::chrome::Frame::Mac)));
            // The text size: the default, but where a screen's name says (kept only while the
            // shots run).
            let text_size = if screen.slug.ends_with("-small") {
                kuvo::yours::TextSize::Small
            } else if screen.slug.ends_with("-larger") {
                kuvo::yours::TextSize::Larger
            } else {
                kuvo::yours::TextSize::Default
            };
            cx.update(|cx| {
                use kuvo::yours::{Change, change};
                change(Change::TextSize(text_size), cx);
                let width = match screen.slug {
                    "sidebar-wide" | "p1-cloud-wide" | "pins-alone-wide" | "pins-widest" => 420.,
                    "pins-names" | "pins-names-row" => 315.,
                    "sidebar-narrow-sessions" | "p1-cloud-narrow" | "subs-narrow-rest" | "subs-narrow-pointer" | "subs-narrow-unfolded" | "pins-alone-smallest" | "pins-smallest" => 216.,
                    "site-hero" | "site-plans" => 228.,
                    // (Dragged as wide as it goes there.)
                    "insights-large-narrowest" | "queue-item-long-title-narrow" => 440.,
                    slug if slug.starts_with("column-title-") && slug.contains("-smallest") => 440.,
                    "sidebar-narrow-bots" | "p1-cloud-strip" | "whats-new-strip" | "whats-new-note-strip" | "column-narrow" | "column-full-screen-narrow" | "pins-narrow" | "pins-alone-strip" | "bots-compact-states" | "bots-resting-sessions-work-compact" | "calm-bots-compact" => kuvo::sidebar::COMPACT_WIDTH,
                    _ => kuvo::sidebar::WIDTH,
                };
                change(Change::SidebarWidth(width), cx);
            });
            // (After your settings are read: the theme named, for light and dark.)
            cx.update(|cx| Theme::set_picks(kuvo_ui::ThemePicks { light: theme.map(Into::into), dark: theme.map(Into::into) }, cx));
            let stand_in = if screen.slug.starts_with("held-box") { StandIn::held_older(Replies::Never) } else if screen.empty { StandIn::empty(Replies::Never) } else if screen.slug == "column-first-day" { column::first_day(NOW) } else { StandIn::at(Replies::Never, NOW) };
            if screen.slug.starts_with("project-starts-") {
                project_starts::fill(&stand_in);
                if screen.slug.starts_with("project-starts-away") {
                    stand_in.share_setup_lists();
                    project_starts::fill(&stand_in.peer_box("key_devbox").unwrap());
                }
            }
            mix_materials(&stand_in);
            // (Kept to print into a terminal once the screen has opened it.)
            let shell = stand_in.clone();
            // (Kept to print on into the running-output screens' command.)
            let printing = stand_in.clone();
            setup_screens! { screen.slug;
            _ if screen.slug.starts_with("pull-") => stand_in.with_every_pull_state(),
            _ if screen.slug.starts_with("panel-file-") => stage_panel_previews(&stand_in),
            "sidebar-long-computer" => {
                stand_in.set_elsewhere(true);
                stand_in.set_computer_name("WWWWW Engineering Workstation East Coast");
            },
            _ if screen.slug.starts_with("archived-") => archived_setup(&stand_in, screen.slug),
            _ if screen.slug.starts_with("whats-new") => whats_new::stand_in(&stand_in, screen.slug, NOW),
            _ if screen.slug == "column" || screen.slug.starts_with("column-") => column::stand_in(&stand_in, screen.slug, NOW),
            _ if screen.slug.starts_with("pins-") => pins::stand_in(&stand_in, screen.slug, NOW),
            _ if screen.slug.starts_with("caps-") => plan_caps::stand_in(&stand_in, screen.slug, NOW),
            "settings5799-vault" => stand_in.with_vault(|vault| vault.drawn("three")),
            _ if screen.slug.starts_with("tabs5807-") => {
                // (As it's read: its answer held back until the picture is taken.)
                stand_in.hold_settings_tabs(screen.slug.ends_with("-reading"));
            },
            _ if screen.slug.starts_with("suggest-") => next_prompt_said(&stand_in, screen.slug),
            "thinking-replies" => thinking_replies(&stand_in),
            "bots-add-menu" => {
                stand_in.live_group_chat();
                stand_in.bot_import();
            },
            _ if screen.slug.starts_with("chief-") => chief_setup(&stand_in, screen.slug),
            _ if screen.slug.starts_with("bot-on-devbox-") => bot_on_devbox_setup(&stand_in, on_devbox(screen.slug).1),
            "bot-page-none" => bot_job_setup(&stand_in, "none"),
            _ if screen.slug.starts_with("bot-job") => bot_job_setup(&stand_in, job_state(screen.slug)),
            _ if screen.slug.starts_with("bot-work") || screen.slug.starts_with("bot-settings") => bot_work_setup(&stand_in, screen.slug),
            _ if screen.slug.starts_with("bot-memory") => bot_memory_setup(&stand_in, memory_state(screen.slug)),
            "tooltip-bot-mark" => stand_in.set_bot_now("bot_mira", serde_json::json!({ "working": 1, "asking": 0, "state": "working", "since": NOW - 60_000. })),
            _ if screen.slug.starts_with("queue-sub-items-") => stand_in.work_item_fixture("wqi_231", serde_json::json!({ "relations": [{ "item": "wqi_243", "kind": "parent-of" }, { "item": "wqi_237", "kind": "parent-of" }] }), None),
            "queue-item-long-title" | "queue-item-long-title-narrow" => stand_in.work_item_fixture("wqi_231", serde_json::json!({ "title": "Keep what was typed when the sign-up email is taken, and say which field to change, without clearing the password or the plan that was picked" }), None),
            _ if screen.slug.starts_with("queue-note-faces") => stand_in.work_item_notes_by_everyone(),
            "queue-item-related" => {
                stand_in.work_item_fixture("wqi_244", serde_json::json!({ "title": "Switching to Rust stops a computer for a whole-home copy, and the Mini was down for sixteen minutes" }), None);
                stand_in.work_item_fixture("wqi_234", serde_json::json!({ "relations": [
                    { "item": "wqi_245", "kind": "parent-of" }, { "item": "wqi_245", "kind": "mentions" }, { "item": "wqi_244", "kind": "mentioned-in" },
                ] }), None);
            },
            _ if screen.slug.starts_with("subs-") => stage_subs(&stand_in, screen.slug),
            _ if screen.slug.starts_with("sidebar-chats-") => {
                use kuvo_box::transport::{Request, Transport as _};
                for _ in 0..10 {
                    stand_in.send(&Request::post("kuvo/sessions", serde_json::json!({}))).expect("a chat");
                }
            },
            "remove-project-long-path" | "remove-project-folder-kept" => {
                use kuvo_box::transport::{Request, Transport as _};
                let route = format!("kuvo/projects?directory={}", kuvo_box::paths::query_value(LONG_FOLDER));
                stand_in.send(&Request::put(route, serde_json::json!({}))).expect("a project");
            },
            "remove-project-folder-kept" => stand_in.keep_project_folders("Its source folder isn’t available as a directory on this computer."),
            _ if screen.slug.starts_with("remove-project-elsewhere") || matches!(screen.slug, "project-menu-elsewhere" | "project-plus-elsewhere") => {
                stand_in.share_setup_lists();
                if screen.slug == "project-plus-elsewhere" {
                    let mini = stand_in.peer_box("key_devbox").expect("its peer");
                    mini.set_computer_name("mini-local");
                    BoxClient::new(stand_in.clone()).make_project("/Users/sam/Desktop/main/kuvo-ai", Some("Kuvo"), &[]).expect("made here");
                    BoxClient::new(mini).make_project("/Users/sam/Projects/kuvo-ai", Some("Kuvo"), &[]).expect("made there");
                }
                if screen.slug.ends_with("-away") {
                    stand_in.setup_away("key_devbox", NOW - 20.0 * 60_000., false);
                }
            },
            _ if screen.slug.starts_with("import-") => {
                stand_in.bot_import();
                match screen.slug {
                    "import-02-bringing-over" => {
                        stand_in.bot_import_hold(Some(3));
                    }
                    "import-04-done-failed" => {
                        stand_in.bot_import_fails("hermes-quill", "Couldn’t read its files — its folder may have moved or is unreadable.");
                    }
                    "import-06a-one-bot-before" | "import-06c-one-bot-after" => {
                        stand_in.bot_import_sources(kuvo::stand_in::bot_import::sample_sources().into_iter().take(1).collect());
                        stand_in.bot_import_bots(kuvo::stand_in::bot_import::sample_bots().into_iter().take(1).collect());
                    }
                    "import-06b-one-bot-during" => {
                        stand_in.bot_import_sources(kuvo::stand_in::bot_import::sample_sources().into_iter().take(1).collect());
                        stand_in.bot_import_bots(kuvo::stand_in::bot_import::sample_bots().into_iter().take(1).collect());
                        stand_in.bot_import_hold(Some(0));
                    }
                    "import-08-month-later" => {
                        stand_in.bot_import_bots(kuvo::stand_in::bot_import::month_later_bots(false));
                    }
                    "import-08b-month-later-nothing-new" => {
                        stand_in.bot_import_bots(kuvo::stand_in::bot_import::month_later_bots(true));
                    }
                    _ => {}
                }
            },
            "group-chat-live" => stand_in.live_group_chat(),
            "group-chat-files" => {
                stand_in.put_file("/Users/sam/Projects/website/shots/pricing-hero.png", encode_png(pricing_hero_image()));
                stand_in.files_group_chat();
            },
            "group-chat-waits" | "group-chat-waits-narrow" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Task),
            "group-chat-offline" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Computer),
            "group-chat-limit" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Limit),
            "group-chat-working-pointed" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Turn),
            "group-chat-leaders" | "group-chat-leaders-narrow" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Leaders),
            "group-chat-stale" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Host),
            "group-chat-leader-missing" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::Leader),
            "group-chat-leader-failed" => stand_in.waiting_group_chat(kuvo::stand_in::GroupWaits::FailedLeader),
            "group-chat-asks" | "group-chat-asks-narrow" => stand_in.rested_group_chat(0),
            "group-chat-long-result" => stand_in.long_group_chat_result(),
            "group-chat-split" => stand_in.rested_group_chat(1),
            "group-chat-handed-out" => stand_in.rested_group_chat(2),

            "bot-unfinished-elsewhere" => stand_in.set_bot_unfinished("bot_wren"),
            "bot-unfinished-here" => stand_in.set_bot_unfinished("bot_docs"),
            "sidebar-narrow-bots" => stand_in.set_bot_now("bot_mira", serde_json::json!({ "working": 1, "asking": 0, "state": "working", "since": NOW - 60_000. })),
            "chat-folder-changes" => {
                // (A chat started in a folder no project holds: its folder, the stand-in's repository.)
                stand_in.set_facts("ses_recipes", |facts| facts["directory"] = serde_json::json!(kuvo::stand_in::git::website()));
            },
            "ui1127-sidebar-times" => {
                for (session, ago) in [("ses_signup", 3.0), ("ses_cms", 4.0)] {
                    stand_in.set_facts(session, |facts| {
                        facts["running"] = serde_json::json!(true);
                        facts["updated"] = serde_json::json!(NOW - ago * 60_000.);
                        facts.as_object_mut().map(|facts| facts.remove("asked"));
                    });
                }
            },
            "changes-underway" => stand_in.set_git_state(&format!("{}/Projects/website", kuvo::stand_in::HOME), 2, Some("merging")),
            "ui1127-bot-elsewhere" => {
                stand_in.move_bot("bot_mira", "devbox");
                stand_in.peer_box("key_devbox").expect("devbox").add_bot("bot_mira", "Mira", serde_json::json!({ "color": "lime", "shape": "pebble", "face": "calm" }));
            },
            "ui1127-create-project-empty" | "ui1127-create-project-browse" => stand_in.share_setup_lists(),
            "ui1127-use-reset" | "ui1127b-rings-two-accounts" => stand_in.set_usage_sample(kuvo::stand_in::areas::UsageSample::Cards),
            _ => if let Some(rest) = screen.slug.strip_prefix("long-messages") {
                long_messages(&stand_in, rest.starts_with("-typed"));
            },
            _ => match screen.slug {
                "todo5750-conversation" => own_todo(&stand_in, "ses_signup", None),
                "todo5750-bot" => own_todo(&stand_in, "ses_mira", Some("Fix the sign-up form that wipes itself on a taken email.")),
                _ => {}
            },
            "warn-failed-send" => stand_in.fail_sends(),
            "warn-bot-away" => stand_in.set_elsewhere(true),
            // A sign-in on another computer, its page passed back by this one (#5362): waiting on a
            // free port; another app holding its port (one held here, for the rest of this run);
            // Antigravity's, which always prints a code.
            _ if screen.slug.starts_with("sign-in-elsewhere-") => {
                stand_in.set_elsewhere(true);
                let held = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a port on this computer");
                let port = held.local_addr().expect("its port").port();
                if screen.slug == "sign-in-elsewhere-busy" { std::mem::forget(held) } else { drop(held) }
                stand_in.set_sign_in_return_port(port);
            },
            _ => if let Some(kind) = screen.slug.strip_prefix("sent-files-") {
                if kind.starts_with("named") { sent_named_message(&stand_in) } else { sent_files_message(&stand_in, kind) }
            },
            _ if screen.slug.starts_with("edit-sent-") => {
                edit_sent_conversation(&stand_in, screen.slug == "edit-sent-after");
                if screen.slug == "edit-sent-files" {
                    stand_in.put_file("/Users/sam/Projects/website/shots/checkout-dark.png", encode_png(checkout_desktop_image(true)));
                    let files = serde_json::json!([{ "type": "file", "mime": "image/png", "filename": "checkout-dark.png", "url": "file:///Users/sam/Projects/website/shots/checkout-dark.png" }]);
                    stand_in.add_message("ses_dark", serde_json::json!({ "type": "user", "id": "msg_d9", "time": { "created": NOW - 2. * 60_000. }, "text": "", "files": files, "canEdit": true }));
                    stand_in.add_message("ses_dark", serde_json::json!({ "type": "assistant", "id": "msg_d10", "time": { "created": NOW - 2. * 60_000. + 1000., "completed": NOW - 90_000. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "The checkout's dark mode keeps the light card behind the total; I'll give it the dark surface." }] }));
                    stand_in.add_message("ses_dark", serde_json::json!({ "type": "idle", "id": "msg_d10i", "time": { "created": NOW - 90_000. }, "outcome": "succeeded" }));
                }
            },
            "warn-stopped-turn" => {
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "user", "id": "msg_limit_u", "time": { "created": NOW - 60_000. }, "text": "Add rate limits per API key: 100 requests a minute." }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "assistant", "id": "msg_limit_a", "time": { "created": NOW - 59_000., "completed": NOW - 58_000. }, "agent": "build", "finish": "error",
                    "content": [{ "type": "text", "text": "Added the sliding-window limiter keyed by API token. Next up is the integration test for burst traffic." }],
                    "error": { "name": "APIError", "data": { "message": "Claude usage limit reached. Your limit will reset at 5pm." } } }));
            },
            "warn-early-version" => {
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "user", "id": "msg_early_u", "time": { "created": NOW - 60_000. }, "text": "Add a test for a taken username" }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "idle", "id": "msg_early_i", "time": { "created": NOW - 58_000. }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger",
                    "metadata": { "kuvo": { "stop": { "kind": "early", "detail": "You’re on an early version, 0.180.0-alpha.19", "actions": [{ "id": "goBack", "label": "Go Back to 0.179.0", "account": "codex-cli" }] } } } }));
            },
            // #5631: a conversation at its agent's usage limit, three messages waiting (one from
            // another agent), as today (`-today`) and in each draft; another agent's message for the
            // next step; and failed reads one after another.
            _ => if let Some(state) = screen.slug.strip_prefix("limit5631-") {
                stand_in.usage_limit("ses_dark", state, NOW);
            },
            _ if screen.slug.starts_with("from5631-") => {
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "user", "id": "msg_from_u", "time": { "created": NOW - 60_000. }, "text": "Wait for the build, then check the toggle." }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "assistant", "id": "msg_from_a", "time": { "created": NOW - 59_000., "completed": NOW - 58_000. }, "agent": "build", "finish": "stop",
                    "content": [{ "type": "text", "text": "The build passed; checking the toggle now." }] }));
                stand_in.set_queue("ses_dark", vec![
                    serde_json::json!({ "id": "msg_from_w", "words": "Heads up: I'm changing the same Theme.tsx in my session. Leave the toggle's markup to me and do only the tokens.", "files": [], "from": "Kuvo Foreman", "fromSession": "ses_signup", "on": "engine", "delivery": "steer", "held": false, "shownIn": "conversation" }),
                ]);
            },
            _ if screen.slug.starts_with("failed5631-") => {
                let failed = |id: &str, file: &str| serde_json::json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "error", "input": { "filePath": file }, "error": { "type": "tool", "message": "Tool execution failed" } },
                    "failure": { "line": "Read 1 file · failed", "reason": "failed", "error": "Tool execution failed: the file is outside the folders this session may read." } });
                let files = ["src/theme/tokens.ts", "src/theme/dark.ts", "src/settings/Theme.tsx", "src/settings/Page.tsx", "src/ui/Toggle.tsx", "src/ui/colors.ts"];
                let mut content = vec![serde_json::json!({ "type": "text", "text": "Reading the theme and settings files." })];
                content.extend(files.iter().enumerate().map(|(n, file)| failed(&format!("t_run{n}"), &format!("/Users/sam/Projects/website/{file}"))));
                content.push(serde_json::json!({ "type": "text", "text": "None of these could be read; I'll ask for access to the folder." }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "user", "id": "msg_run_u", "time": { "created": NOW - 60_000. }, "text": "Move the settings page onto the dark mode tokens." }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "assistant", "id": "msg_run_a", "time": { "created": NOW - 59_000., "completed": NOW - 50_000. }, "agent": "build", "finish": "stop",
                    "metadata": { "kuvo": { "stepGroups": [{ "key": "msg_run_a#1", "parts": [1, 2, 3, 4, 5, 6], "line": "Read 6 files", "done": "Read 6 files",
                        "failed": [{ "key": "msg_run_a#1", "line": "Read 6 files", "parts": [1, 2, 3, 4, 5, 6] }] }] } },
                    "content": content }));
            },
            _ if screen.slug.starts_with("conversation-failed-step") => {
                let refused = "Blocked: sleep 240 followed by: cd /Users/sam/Projects/website scripts/build.sh status tail -3 /private/tmp/claude-501/-Users-sam-Projects-website/28e29ba5/tasks/bcj6wfy9b.output. To wait for a condition, use Monitor with an until-loop (e.g. `until <check>; do sleep 2; done`). To wait for a command you started, use run_in_background: true. Do not chain shorter sleeps to work around this block.";
                let raw = format!("<tool_use_error>{refused}</tool_use_error>");
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "user", "id": "msg_fail_u", "time": { "created": NOW - 60_000. }, "text": "Wait for the build, then check the toggle." }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "assistant", "id": "msg_fail_a", "time": { "created": NOW - 59_000., "completed": NOW - 58_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "text", "text": "Waiting on the build before I check the toggle." },
                    { "type": "tool", "id": "t_fail", "name": "shell", "state": { "status": "error", "input": { "command": "sleep 240; cd /Users/sam/Projects/website && scripts/build.sh status" }, "error": { "type": "tool", "message": raw }, "content": [{ "type": "text", "text": raw }] },
                      "failure": { "line": "Ran 1 command · blocked", "reason": "blocked", "error": refused } },
                    { "type": "text", "text": "The build will tell me when it's done." }
                ] }));
                stand_in.add_message("ses_dark", serde_json::json!({ "type": "assistant", "id": "msg_fail_b", "time": { "created": NOW - 57_000., "completed": NOW - 56_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "tool", "id": "t_fail2", "name": "read", "state": { "status": "error", "input": { "filePath": "/Users/sam/Projects/website/src/theme/toggle.tsx" }, "error": { "type": "tool", "message": "<tool_use_error>File does not exist. Note: your current working directory is /Users/sam/Projects/website.</tool_use_error>" } },
                      "failure": { "line": "Read 1 file · not found", "reason": "not found", "error": "File does not exist. Note: your current working directory is /Users/sam/Projects/website." } },
                    { "type": "text", "text": "The toggle lives in `src/settings/Theme.tsx`; checking it there." }
                ] }));
            },
            _ if screen.slug.starts_with("conversation-subagent") || screen.slug == "mode-once-subagent" => {
                stand_in.subagent_of("ses_sub", "ses_signup");
                stand_in.set_model_state("ses_sub", serde_json::json!({ "model": { "providerID": "anthropic", "id": "claude-haiku-4-5" }, "name": "Haiku 4.5", "runs": true, "fixed": true }));
                stand_in.add_message("ses_sub", serde_json::json!({ "type": "user", "id": "msg_sub_u", "time": { "created": NOW - 60_000. }, "text": "Check the other forms on the site for the same wiping bug." }));
                stand_in.add_message("ses_sub", serde_json::json!({ "type": "assistant", "id": "msg_sub_a", "time": { "created": NOW - 59_000., "completed": NOW - 50_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "tool", "id": "t_sub1", "name": "grep", "state": { "status": "completed", "input": { "pattern": "reset\\(" }, "content": [{ "type": "text", "text": "src/forms/Contact.tsx\nsrc/forms/Newsletter.tsx" }] } },
                    { "type": "text", "text": "The contact and newsletter forms reset the same way on an error. The sign-up fix applies to both." }
                ] }));
                if screen.slug.ends_with("no-messages") {
                    stand_in.set_facts("ses_sub", |facts| facts["messages"] = serde_json::json!({ "via": "none", "note": "Claude Code's Explore agents can't take messages." }));
                }
            },
            _ if screen.slug.starts_with("model-look-") => {
                let update = |label: &str| serde_json::json!({ "id": "update", "label": label, "providers": ["claude-code"] });
                let news = match screen.slug.trim_start_matches("model-look-") {
                    "asking" => serde_json::json!({ "tone": "busy", "title": "Asking Claude Code…" }),
                    "nothing" => serde_json::json!({ "tone": "quiet", "title": "Nothing new. Checked {ago}.", "short": "Nothing new", "since": NOW }),
                    "new" => serde_json::json!({ "tone": "plain", "title": "Opus is new" }),
                    "out" => serde_json::json!({ "tone": "plain", "title": "Claude Code 2.4.2 is out", "detail": "You have 2.4.1", "action": update("Update") }),
                    "updating" => serde_json::json!({ "tone": "busy", "title": "Updating Claude Code…", "detail": "You can keep working" }),
                    "updated" => serde_json::json!({ "tone": "plain", "title": "Claude Code is now 2.4.2", "detail": "No new models in it" }),
                    "silent" => serde_json::json!({ "tone": "warning", "title": "Couldn’t ask Claude Code", "detail": "List from 2 hours ago",
                        "action": { "id": "look", "label": "Try Again", "providers": ["claude-code"] } }),
                    "several" => serde_json::json!({ "tone": "warning", "title": "Couldn’t ask Codex", "detail": "No new models from the others",
                        "action": { "id": "look", "label": "Try Again", "providers": ["codex-cli"] } }),
                    "early" => serde_json::json!({ "tone": "plain", "title": "Codex 0.180.0-alpha.19", "detail": "Early version. Can have bugs.",
                        "action": { "id": "getEarly", "label": "Get It", "providers": ["codex-cli"] } }),
                    "failed" => serde_json::json!({ "tone": "warning", "title": "Update didn’t finish", "detail": "Claude Code is still 2.4.1 after “claude update”.", "action": update("Try Again") }),
                    _ => serde_json::Value::Null,
                };
                let mut lines = serde_json::json!({ "rest": { "tone": "quiet", "title": "Checked {ago}", "since": NOW - 7_200_000. } });
                if !news.is_null() {
                    lines["news"] = news;
                    lines["newsAt"] = serde_json::json!(NOW + 1.);
                }
                if screen.slug.ends_with("antigravity") || screen.slug.contains("-names-") {
                    stand_in.offers_antigravity();
                    stand_in.set_starred(vec![("antigravity", "claude-opus-5-5"), ("antigravity", "gemini-3-pro"), ("claude-code", "opus")]);
                }
                let new = if screen.slug == "model-look-new" { serde_json::json!([{ "providerID": "claude-code", "id": "opus", "at": NOW + 1. }]) } else { serde_json::json!([]) };
                stand_in.set_look(serde_json::json!({ "at": NOW, "agents": { "claude-code": lines, "claude-code@w0rk1a2b": lines, "antigravity": lines }, "others": lines, "all": lines, "new": new }));
            },
            _ if screen.slug.starts_with("remove993") => {
                stand_in.set_model_state("ses_mira", serde_json::json!({
                    "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": "removed",
                    "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": "Claude Code was removed from this computer: add it back to use opus, or choose another model.",
                    "action": { "do": "add", "label": "Add Back", "help": "Add Claude Code back" } }));
            },
            "grok-old-conversation" => {
                stand_in.set_model_state("ses_mira", serde_json::json!({
                    "model": { "providerID": "grok-cli", "id": "grok-5" }, "runs": false, "missing": "gone", "choose": true,
                    "refusal": "grok-5 is no longer available: choose another model.",
                    "action": { "do": "choose", "label": "Choose a Model", "help": "Choose another model" } }));
            },
            _ if screen.slug.starts_with("chip5533") || screen.slug == "picker5579-signed-out" => {
                stand_in.set_model_state("ses_mira", serde_json::json!({
                    "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": "signIn",
                    "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": "opus needs a sign-in to Claude Code: sign in, or choose another model.",
                    "action": { "do": "signIn", "label": "Sign In", "help": "Sign in to Claude Code" } }));
            },
            "wake5532-replies" => {
                let still = |id: &str, at: f64| serde_json::json!({ "type": "user", "id": id, "time": { "created": at }, "text": "[Session still working] \"New Skill: writing a skill in a small sheet\" in kuvo-ai (address ses_skill): its turn ended…",
                    "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "“New Skill: writing a skill in a small sheet” still working" }, "news": [] } } });
                let idle = |id: &str, at: f64| serde_json::json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
                let said = |id: &str, at: f64, content: serde_json::Value| serde_json::json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1000. }, "agent": "build", "finish": "stop", "content": content });
                let t = NOW - 600_000.;
                stand_in.add_message("ses_mira", serde_json::json!({ "type": "user", "id": "w_u1", "time": { "created": t }, "text": "Delete the old branches, and leave the MacBook signed out." }));
                stand_in.add_message("ses_mira", said("w_a1", t + 1000., serde_json::json!([
                    { "type": "tool", "id": "w_t1", "name": "bash", "state": { "status": "completed", "input": { "command": "git branch -D old-1 old-2" } } },
                    { "type": "tool", "id": "w_t2", "name": "edit", "state": { "status": "completed", "input": { "filePath": "/Users/sam/notes.md" } } },
                    { "type": "text", "text": "I deleted the 8 branches and their old working copies. Their last commits are saved in my notes.\n\nI'll leave the MacBook signed out." }
                ])));
                stand_in.add_message("ses_mira", idle("w_i1", t + 3000.));
                stand_in.add_message("ses_mira", still("w_n1", t + 200_000.));
                stand_in.add_message("ses_mira", said("w_a2", t + 201_000., serde_json::json!([{ "type": "text", "text": "The skill editor session is still waiting its turn behind other sessions' builds. Nothing to do until it reports." }])));
                stand_in.add_message("ses_mira", idle("w_i2", t + 203_000.));
                stand_in.add_message("ses_mira", still("w_n2", t + 400_000.));
                stand_in.add_message("ses_mira", said("w_a3", t + 401_000., serde_json::json!([{ "type": "text", "text": "The skill editor session fixed the four compile errors its first type check found. It's now waiting for another session's build to finish. There's nothing for me to do until it reports." }])));
                stand_in.add_message("ses_mira", idle("w_i3", t + 403_000.));
            },
            "sidebar5386-unread-hidden" => {
                use kuvo_box::transport::Transport as _;
                stand_in.share_setup_lists();
                for _ in 0..6 {
                    let _ = stand_in.send(&kuvo_box::transport::Request::post("kuvo/sessions", serde_json::json!({ "project": format!("{}/Projects/website", kuvo::stand_in::HOME) })));
                }
                stand_in.unread("ses_lighthouse", NOW - 60_000.0);
                stand_in.unread("ses_lifetimes", NOW - 60_000.0);
                if let Some(devbox) = stand_in.peer_box("key_devbox") {
                    devbox.unread("ses_invoices", NOW - 60_000.0);
                }
            },
            _ => if let Some(case) = screen.slug.strip_prefix("sidebar5606-subagent-") {
                stand_in.set_facts("ses_signup", |facts| facts["subagents"] = serde_json::json!(["ses_sub"]));
                stand_in.set_facts("ses_sub", |facts| {
                    facts["running"] = serde_json::json!(true);
                    facts["atWork"] = serde_json::json!(case == "at-work");
                });
            },
            "sidebar-show-more" => {
                for _ in 0..40 {
                    use kuvo_box::transport::Transport as _;
                    let _ = stand_in.send(&kuvo_box::transport::Request::post("kuvo/sessions", serde_json::json!({ "project": format!("{}/Projects/website", kuvo::stand_in::HOME) })));
                }
            },
            _ if screen.slug.starts_with("library-") => {
                stand_in.library_sample(screen.slug == "library-empty");
                if screen.slug.starts_with("library-deleted") {
                    stand_in.library_deleted(&["lib_04"]);
                }
            },
            _ if screen.slug.starts_with("market-") => {
                use kuvo::stand_in::marketplace::Sample;
                stand_in.marketplace_sample(if screen.slug == "market-empty" { Sample::Fresh } else { Sample::InUse });
                stand_in.marketplace_older(screen.slug == "market-older" || screen.slug.starts_with("market-add-"));
                if screen.slug == "market-late" {
                    stand_in.marketplace_list_state(Some("unanswered"));
                }
                match screen.slug.trim_start_matches("market-page-").trim_end_matches("-narrow") {
                    "skill-update" | "update" => stand_in.marketplace_skill_update("pr-checklist"),
                    "import-partly" => stand_in.marketplace_import_fail_on(Some("release")),
                    "import-none" => stand_in.marketplace_import_empty(true),
                    "import-failed" => stand_in.marketplace_import_fails(true),
                    state if state.starts_with("turn-") => market_turn(&stand_in, state.trim_start_matches("turn-")),
                    _ => {}
                }
                if let Some(step) = screen.slug.strip_prefix("market-fleet-") {
                    market_fleet(&stand_in, step);
                }
                if let Some(step) = screen.slug.strip_prefix("market-5571-") {
                    market_5571(&stand_in, step);
                }
                if let Some(state) = screen.slug.strip_prefix("market-5737-") {
                    stand_in.marketplace_list_state(Some(match state {
                        "confirmed" => "confirmed",
                        "unanswered" => "unanswered",
                        _ => "checking",
                    }));
                }
            },
            _ => match screen.slug {
                "usage-many" => stand_in.set_usage_sample(UsageSample::Many),
                "usage-one" => stand_in.set_usage_sample(UsageSample::One),
                "usage-failed" => stand_in.set_usage_sample(UsageSample::Failed),
                "usage-stale" => stand_in.set_usage_sample(UsageSample::Stale),
                "ring-card-antigravity-4" | "ring-card-codex-no-resets" | "ring-card-pinned" | "ring-card-plans-four" => stand_in.set_usage_sample(UsageSample::CardsFew),
                "ring-card-plans-week-used-up" | "ring-card-plans-not-read" | "ring-card-plans-week-pinned" => stand_in.set_usage_sample(UsageSample::CardsPlans),
                "ring-card-pin-waiting" => {
                    stand_in.set_usage_sample(UsageSample::Cards);
                    stand_in.hold_ring_pins();
                }
                "ring-card-antigravity-as-of" | "ring-card-antigravity-reading" | "ring-card-codex-old-week" => stand_in.set_usage_sample(UsageSample::CardsAsOf),
                "ring-card-antigravity-read" => stand_in.set_usage_sample(UsageSample::CardsRead),
                "rings-one-old" => stand_in.set_usage_sample(UsageSample::CardsOneOld),
                slug if slug.starts_with("ring-card-case-") => stand_in.set_usage_sample(UsageSample::Case(&slug["ring-card-case-".len()..])),
                slug if slug.starts_with("ring-card-every-kind-") => stand_in.set_usage_sample(UsageSample::CardsEveryKind),
                slug if slug.starts_with("ring-card-") => stand_in.set_usage_sample(UsageSample::Cards),
                _ => {}
            },
            _ if screen.slug.starts_with("model-picker") => {
                // A star, and more providers' models, as a box with several accounts has.
                stand_in.set_starred(vec![("openai", "gpt-6"), ("codex-cli", "gpt-6-luna"), ("anthropic", "claude-opus-5-5")]);
                stand_in.more_models(24);
                stand_in.offers_codex();
                if screen.slug == "model-picker-grok-build" {
                    stand_in.offers_grok_build();
                }
            },
            "model-chip" | "settings-a-models-picker" => {
                stand_in.set_starred(vec![("openai", "gpt-6"), ("anthropic", "claude-opus-5-5")]);
                stand_in.offers_codex();
            },
            _ => match screen.slug {
                "model-picker-claude-code" => stand_in.claude_accounts(&[("sam@example.com", Some("Max")), ("Work", Some("Team"))]),
                "model-picker-accounts-one" => stand_in.claude_accounts(&[("sam@example.com", Some("Max"))]),
                "model-picker-accounts-two" | "model-picker-accounts-search" => stand_in.claude_accounts(&[("sam@example.com", Some("Ultra")), ("sam@studio.example", Some("Max"))]),
                "model-picker-accounts-ten-open" => stand_in.claude_accounts(&[
                    ("sam@example.com", Some("Max")), ("Work", Some("Team")), ("Personal", Some("Pro")), ("Client A", Some("Team")), ("Client B", Some("Pro")),
                    ("design@example.com", Some("Max")), ("ops@example.com", Some("Pro")), ("Research", Some("Max")), ("Side project", Some("Pro")), ("qa@example.com", Some("Pro")),
                ]),
                _ => {}
            },
            _ if screen.slug.starts_with("bot-new") => {
                let slug = screen.slug;
                stand_in.catalog_bots(new_bot_suggestions());
                stand_in.share_setup_lists();
                NEW_BOT.with(|shot| *shot.borrow_mut() = Some((slug, stand_in.peer_box("key_devbox").expect("devbox"))));
                match slug {
                    "bot-new-unread" => stand_in.catalog_readable(false),
                    "bot-new-refused" => stand_in.bots_changeable(false),
                    "bot-new-one-computer" => stand_in.computers_alone(),
                    "bot-new-no-model" => stand_in.nothing_runs(),
                    _ => {}
                }
            },
            _ if screen.slug.starts_with("settings-agents") => stand_in.show_agents(),
            _ if screen.slug.starts_with("settings-vault-damaged-") => {
                stand_in.show_vault();
                stand_in.with_vault(|vault| vault.damage(screen.slug.trim_start_matches("settings-vault-damaged-")));
            },
            _ if screen.slug.starts_with("queue-missing") => {
                use kuvo::stand_in::queue::Missing;
                stand_in.queue_missing(Some(match screen.slug {
                    "queue-missing-failed" => Missing::Fails,
                    "queue-missing-elsewhere" => Missing::Elsewhere,
                    _ => Missing::Alone,
                }));
            },
            _ if screen.slug.starts_with("settings-vault-topic-") => {
                let state=screen.slug.trim_start_matches("settings-vault-topic-");
                stand_in.show_vault();
                stand_in.with_vault(|vault|vault.topic(state));
                if matches!(state,"first"|"unanswered") {stand_in.hold_settings_tabs(true);}
            },
            _ if screen.slug.starts_with("settings-vault") => {
                use serde_json::json;
                stand_in.show_vault();
                // What the Integration Tokens rows open (#5638): Integrations across This Mac,
                // hetzner, lokum and two more; GitHub's token on This Mac and hetzner, Sentry's
                // refused on lokum, as the Vault's rows say.
                if screen.slug.starts_with("settings-vault-token") {
                    stand_in.with_vault(|vault| vault.token_sheets(Some("here-key")));
                }
                if screen.slug.starts_with("settings-vault-integration-tokens-open") {
                    use kuvo::stand_in::marketplace::{Layout, Sample};
                    stand_in.marketplace_sample(Sample::InUse);
                    stand_in.marketplace_fleet(Layout::Five);
                    for (app, computer) in [("github", "here-key"), ("github", "hetzner-key"), ("linear", "here-key")] {
                        stand_in.marketplace_sign_in_done(app, computer);
                    }
                    stand_in.marketplace_sign_in_refused("sentry", "lokum-key");
                }
                match screen.slug {
                    "settings-vault-held-edit" | "settings-vault-only-elsewhere" => stand_in.with_vault(|vault| vault.held_elsewhere("hetzner", false, true)),
                    "settings-vault-held-unanswered" => stand_in.with_vault(|vault| vault.held_elsewhere("hetzner", false, false)),
                    "settings-vault-held-away" => stand_in.with_vault(|vault| vault.held_elsewhere("hetzner", true, true)),
                    _ => {}
                }
                if screen.slug == "settings-vault-locked" {
                    stand_in.with_vault(|vault| vault.locked = true);
                }
                // The Mac that has Kuvo 0.7's passwords, and where bringing them over stands.
                let moved = |more: serde_json::Value| {
                    let mut rehome = json!({ "state": "done", "way": "move", "owed": ["passwords"], "signInsWaiting": 42 });
                    for (key, value) in more.as_object().into_iter().flatten() {
                        rehome[key] = value.clone();
                    }
                    rehome
                };
                let skipped = json!([
                    { "site": "github.com", "username": "octo-old@example.com", "why": "Already in the vault as “GitHub”: the one there was kept." },
                    { "site": "192.168.1.20:8080", "why": "No website address." },
                    { "site": "intranet.acme.dev", "username": "sam", "why": "The password could not be read exactly." }
                ]);
                let rehome = match screen.slug {
                    "settings-vault" | "settings-vault-narrow" | "settings-vault-empty" | "settings-vault-import-explain" => Some(moved(json!({}))),
                    "settings-vault-import-asking" => Some(moved(json!({ "signIns": { "state": "asking", "total": 45, "processed": 12 } }))),
                    "settings-vault-import-done" | "settings-vault-import-why" => Some(moved(json!({ "owed": [], "signIns": { "state": "done", "added": 42, "kept": 0, "skipped": skipped } }))),
                    "settings-vault-import-denied" => Some(moved(json!({ "signIns": { "state": "failed", "message": "Keychain access was denied.", "failure": "denied" } }))),
                    _ => None,
                };
                stand_in.with_vault(|vault| {
                    vault.rehome = rehome;
                    match screen.slug {
                        "settings-vault-who" => vault.access_list(2, false),
                        "settings-vault-who-many" => vault.access_list(12, false),
                        "settings-vault-who-empty" => vault.access_list(0, false),
                        "settings-vault-who-paused" => vault.access_list(2, true),
                        _ => {}
                    }
                    if screen.slug == "settings-vault-empty" {
                        vault.empty();
                    }
                    if screen.slug == "settings-vault-search" {
                        vault.with_sign_ins(1000);
                    }
                });
            },
            _ => if let Some(shot) = screen.slug.strip_prefix("vault6-") {
                stand_in.show_vault();
                let which = match shot {
                    "02-twenty-four-items" | "06-add-api-key-from-ask" => "many",
                    "03-empty" => "empty",
                    _ => "three",
                };
                stand_in.with_vault(|vault| {
                    vault.drawn(which);
                    match shot {
                        "x-two-hundred" => vault.with_items(197),
                        _ if shot.starts_with("p-") => {
                            vault.access_list(2, false);
                            vault.bots_on_three(if shot.starts_with("p-few") { 6 } else { 32 }, shot == "p-few-missing");
                        }
                        "x-long-names" | "x-narrow" => vault.with_items(3),
                        _ => {}
                    }
                });
            },
            "compaction-running" => stand_in.running_compaction(),
            "activity-foreground-command" => {
                stand_in.set_background("ses_signup", serde_json::json!({
                    "commands": [{ "id": "shl_triage", "command": "bash scripts/triage.sh --since beta.33 --all", "started": NOW - 754_000.0, "agents": true }],
                    "subagents": [],
                }), &[("shl_triage", "checked 12 of 40 reports")]);
            },
            _ if screen.slug.starts_with("send-while-working") => {
                if screen.slug.contains("finishes") {
                    stand_in.takes_nothing_mid_turn("ses_signup");
                }
                let mut waits = vec![
                    serde_json::json!({ "id": "msg_w0", "words": "Check the error copy against the tone guide too", "files": [], "from": null, "on": "engine", "delivery": "steer", "held": false }),
                    serde_json::json!({ "id": "msg_w1", "words": "Then do the same for the password field: keep it, and say what's wrong with it", "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false }),
                    serde_json::json!({ "id": "msg_w2", "words": "The design review is at 3: the error copy should match the new tone guide.", "files": ["tone-guide.pdf"], "from": "Mira", "on": "box", "delivery": "queue", "held": false }),
                ];
                // (Nothing goes for the next step where there is none.)
                if screen.slug.contains("finishes") { waits.remove(0); }
                stand_in.set_queue("ses_signup", waits);
            },
            _ if screen.slug.starts_with("project-place-") => {
                use serde_json::json;
                let mut project = json!({ "placement": "plc_1", "computer": "key_studio", "from": "key_stand_in", "directory": "/home/kuvo/website", "state": "copying",
                    "progress": { "doneBytes": 45, "totalBytes": 100 }, "waiting": null, "error": null, "env": { "found": [], "copied": false, "asked": false, "shown": null },
                    "shown": { "tone": "working", "words": "Getting website ready on Studio… 45%", "short": "Getting website ready on Studio… 45%", "card": false } });
                match screen.slug {
                    "project-place-ready" => {
                        project["env"] = json!({ "found": [".env", ".env.local"], "asked": false, "copied": false, "shown": { "tone": "quiet", "words": "website has files Git doesn’t keep: .env and .env.local stay on MacBook Pro unless you copy them. Kuvo remembers this for website.", "short": "website has files Git doesn’t keep", "card": true, "action": { "id": "copy_env", "label": "Also copy .env files" } } });
                    }
                    "project-place-key" => {
                        project["state"] = json!("waiting");
                        project["shown"] = json!({ "tone": "working", "words": "Waiting for MacBook Pro to copy website: Studio can’t get it from GitHub without an SSH key bots may use. Add one to the Vault, or open Kuvo on MacBook Pro.", "short": "Waiting for MacBook Pro to copy website", "card": true, "action": { "id": "add_key", "label": "Add SSH Key…" } });
                    }
                    _ => {}
                }
                stand_in.set_project("ses_dark", Some(project));
                stand_in.set_queue("ses_dark", vec![json!({ "id": "msg_p2s", "words": "Now do the same for the billing page", "files": [], "from": null, "on": "box", "delivery": "queue", "held": false })]);
            },
            "not-sent-yet" => {
                let line = "Not sent yet · waiting to reach mini-local";
                stand_in.set_queue("ses_signup", vec![
                    serde_json::json!({ "id": "msg_w0", "words": MSGFIX_SENT, "files": [], "from": null, "on": "box", "delivery": "steer", "held": false, "deliveryLine": line }),
                    serde_json::json!({ "id": "msg_w1", "words": MSGFIX_QUEUED, "files": [], "from": null, "on": "box", "delivery": "queue", "held": false, "deliveryLine": line }),
                ]);
            },
            _ if screen.slug.starts_with("msgfix-") => {
                stand_in.set_queue("ses_signup", vec![
                    serde_json::json!({ "id": "msg_w0", "words": MSGFIX_SENT, "files": [], "from": null, "on": "engine", "delivery": "steer", "held": false }),
                    serde_json::json!({ "id": "msg_w1", "words": MSGFIX_QUEUED, "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false }),
                ]);
                match screen.slug {
                    "msgfix-sent-delivered" => stand_in.deliver_waiting("ses_signup", "msg_w0"),
                    "msgfix-already-went" => stand_in.deliver_waiting("ses_signup", "msg_w1"),
                    _ => {}
                }
            },
            "questions-folded" | "questions-narrow" | "questions" => {
                use serde_json::json;
                let mut form = kuvo::stand_in::cms_question();
                form["questions"].as_array_mut().unwrap().extend([
                    json!({
                        "key": "q1", "title": "Drafts", "question": "Which drafts should move?",
                        "options": [
                            {"value": "review", "label": "In review", "description": null},
                            {"value": "ready", "label": "Ready to publish", "description": null}
                        ],
                        "multiple": true, "custom": true, "required": false
                    }),
                    json!({
                        "key": "q2", "title": "Launch", "question": "When should the new blog go live?",
                        "options": [
                            {"value": "now", "label": "As soon as the posts move", "description": null},
                            {"value": "review", "label": "After I review the preview", "description": null},
                            {"value": "monday", "label": "Next Monday", "description": null}
                        ],
                        "multiple": false, "custom": true, "required": true
                    })
                ]);
                for (index, question) in form["questions"].as_array_mut().unwrap().iter_mut().enumerate() {
                    question["of"] = json!(format!("Question {} of 3", index + 1));
                }
                stand_in.set_asks("ses_cms", vec![form]);
            },
            // The rate limits' conversation waits on a permission; another one waits behind it.
            _ => {
                let mut second = kuvo::stand_in::redis_permission();
                second["id"] = serde_json::json!("per_push");
                stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), second]);
            },
            "feedback-unread" => stand_in.feedback_unread(true),
            "feedback-no-version" => stand_in.feedback_versionless(true),
            "asking-project" | "asking-project-folder" => stand_in.set_asks("ses_limits", vec![kuvo::stand_in::project_ask(screen.slug == "asking-project-folder")]),
            _ if screen.slug.starts_with("bot-suggested") => {
                stand_in.suggested_bot("ses_dark", NOW);
                if screen.slug.ends_with("-no") {
                    BoxClient::new(stand_in.clone()).answer_ask("ses_dark", "prp_suggest", &kuvo_box::asks::Answer::undo()).expect("said no to");
                }
            },
            _ if screen.slug.starts_with("bots-changed") => {
                stand_in.changed_bots("ses_dark", screen.slug.ends_with("-past"), NOW);
                if screen.slug.ends_with("-undone") {
                    let client = BoxClient::new(stand_in.clone());
                    for id in ["prp_model", "prp_pause"] { client.answer_ask("ses_dark", id, &kuvo_box::asks::Answer::undo()).expect("undone"); }
                }
            },
            _ if screen.slug.starts_with("changed-settings") => stand_in.changed_settings("ses_dark", NOW),
            "changed-market" => stand_in.changed_market("ses_dark", NOW),
            _ if screen.slug.starts_with("proposal-") => {
                use kuvo::stand_in::proposals::Proposal;
                stand_in.proposing("ses_dark", match screen.slug.trim_start_matches("proposal-") {
                    "change" | "change-whole" | "saved" => Proposal::Change,
                    "job-changed" => Proposal::BotJob,
                    "bot-held" => Proposal::BotHeld,
                    "bot-changed" | "bot-changed-narrow" => Proposal::BotChanged,
                    "bot-cut-short" => Proposal::BotCutShort,
                    "bot-delete" | "bot-kept" => Proposal::BotDelete,
                    "bot-team-part" => Proposal::BotTeamPart,
                    team if team.starts_with("bot-team") => Proposal::BotTeam,
                    bot if bot.starts_with("bot") => Proposal::Bot,
                    "since" => Proposal::Since,
                    "theirs" => Proposal::Theirs,
                    "by-hand" | "by-hand-changed" => Proposal::ByHand,
                    "setting" => Proposal::Setting,
                    "move" => Proposal::Move,
                    "move-away" => Proposal::MoveAway,
                    "report" | "report-narrow" => Proposal::Report,
                    "report-plain" => Proposal::ReportPlain,
                    "setting-delete" => Proposal::SettingDelete,
                    "setting-gone" => Proposal::SettingGone,
                    "setting-away" => Proposal::SettingAway,
                    since if since.starts_with("setting-since") => Proposal::SettingSince,
                    "skill-from" | "skill-from-all" => Proposal::SkillFrom,
                    "skill-update" => Proposal::SkillUpdate,
                    "skill-turn-on" => Proposal::SkillTurnOn,
                    "skill-restore" => Proposal::SkillRestore,
                    skills if skills.starts_with("skills-from") => Proposal::SkillsFrom,
                    "service-connect" | "service-connected" => Proposal::ServiceConnect,
                    "service-sign-in" => Proposal::ServiceSignIn,
                    "service-key" => Proposal::ServiceKey,
                    "service-open" | "service-open-added" => Proposal::ServiceOpen,
                    "service-command" | "service-command-narrow" => Proposal::ServiceCommand,
                    "service-away" => Proposal::ServiceAway,
                    "service-turn-on" => Proposal::ServiceTurnOn,
                    "service-turn-off" | "service-turn-off-narrow" => Proposal::ServiceTurnOff,
                    "service-remove" | "service-removed" | "service-kept" => Proposal::ServiceRemove,
                    _ => Proposal::New,
                }, NOW);
                match screen.slug.trim_start_matches("proposal-") {
                    "bot-created" => stand_in.digest_works(serde_json::json!({ "state": "working", "words": "Created. It’s on its first work." }), NOW),
                    "bot-first-done" | "bot-first-done-narrow" => stand_in.digest_works(serde_json::json!({ "state": "done", "words": "Its first work is done.", "result": "Customers can now pay with a saved card. Search on the phone finds past orders, and two checkout errors are fixed. 14 more changes are internal." }), NOW),
                    "bot-team-created" => stand_in.team_works(NOW),
                    "bot-first-stopped" => stand_in.digest_works(serde_json::json!({ "state": "stopped", "words": "Created, but its first work stopped. Its chat says why." }), NOW),
                    _ => {}
                }
                if screen.slug.starts_with("proposal-left") { stand_in.offer_left("ses_dark", NOW); }
            },
            _ if screen.slug.starts_with("reason-") => reasons::stage(&stand_in, screen.slug),
            _ if screen.slug.starts_with("asking-over-") => stage_over(&stand_in, screen.slug),
            "question-low" | "question-long" | "question-long-low" | "question-title-low" => stage_question(&stand_in, screen.slug),
            "asking-folded" => {
                let mut behind = [kuvo::stand_in::redis_permission(), kuvo::stand_in::redis_permission()];
                behind[0]["id"] = serde_json::json!("per_push");
                behind[1]["id"] = serde_json::json!("per_test");
                stand_in.set_asks("ses_limits", std::iter::once(kuvo::stand_in::redis_permission()).chain(behind).collect());
            },
            "asking-instead" | "asking-failed" | "asking-narrow" => stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]),
            "asking-change" => {
                let mut ask = kuvo::stand_in::redis_permission();
                ask["title"] = serde_json::json!("Change this file?");
                ask["command"] = serde_json::json!(null);
                ask["files"] = serde_json::json!([{ "file": "src/limits.ts", "patch": "@@ -1,3 +1,3 @@\n export const limits = {\n-  perMinute: 60,\n+  perMinute: 100,\n }\n", "additions": 1, "deletions": 1, "status": "modified" }]);
                stand_in.set_asks("ses_limits", vec![ask]);
            },
            "asking-form" => stand_in.set_asks("ses_limits", vec![serde_json::json!({
                "session": "ses_limits", "id": "ticket", "kind": "elicitation", "mode": "form", "server": "tickets", "title": "Tickets",
                "message": "Which project should the ticket go in?", "dismiss": true,
                "fields": [
                    { "key": "project", "title": "Project", "type": "enum", "required": true, "default": "web", "options": [{ "value": "web", "label": "Website" }, { "value": "api", "label": "API" }] },
                    { "key": "title", "title": "Title", "type": "string", "default": "Add rate limits per API key", "required": true },
                    { "key": "urgent", "title": "It’s urgent", "type": "boolean", "default": false, "required": false }
                ]
            })]),
            "asking-link" => stand_in.set_asks("ses_limits", vec![serde_json::json!({
                "session": "ses_limits", "id": "ticket", "kind": "elicitation", "mode": "url", "server": "tickets", "title": "Tickets",
                "message": "Sign in to go on.", "url": "https://tickets.example/login", "dismiss": true
            })]),
            "asking-page" => stand_in.set_asks("ses_limits", vec![serde_json::json!({
                "kind": "browser", "id": "browser_x", "session": "ses_limits", "title": "Sign in to tickets.example",
                "shown": { "yes": "Sign In", "note": "This goes into the page, not the chat." },
                "questions": [
                    { "key": "username", "question": "Email or username", "masked": false, "multiple": false, "required": true, "custom": true },
                    { "key": "password", "question": "Password", "masked": true, "multiple": false, "required": true, "custom": true }
                ]
            })]),
            "asking-why" | "asking-typed" => {
                let mut ask = kuvo::stand_in::redis_permission();
                ask["shown"] = serde_json::json!({ "why": "The rate limits need one counter all three servers share" });
                stand_in.set_asks("ses_limits", vec![ask]);
            },
            "asking-taken-back" => stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]),
            "asking-away" => {
                stand_in.share_setup_lists();
                stand_in.peer_box("key_devbox").expect("devbox").set_asks("ses_releases", vec![kuvo::stand_in::vault_run_ask(false, true)]);
            },
            "asking-code" => stand_in.set_asks("ses_limits", vec![serde_json::json!({
                "kind": "browser", "id": "browser_x", "session": "ses_limits", "title": "Enter the code tickets.example sent you",
                "shown": { "until": NOW + 14. * 60_000., "note": "The code goes into the page, not the chat." },
                "questions": [{ "key": "code", "question": "Code", "masked": false, "multiple": false, "required": true, "custom": true }]
            })]),
            _ if screen.slug.starts_with("landed-") => landed(&stand_in, screen.slug),
            "asking-elsewhere" => {
                let mut ask = kuvo::stand_in::redis_permission();
                ask["shown"] = serde_json::json!({ "title": ask["title"], "line": "In Fix the upload tests: Codex says: “The tests need a fresh database”", "about": "command", "waits": true,
                    "from": { "name": "Codex", "provider": "codex-cli" }, "in": { "session": "ses_api", "title": "Fix the upload tests" } });
                stand_in.set_asks("ses_limits", vec![ask]);
            },
            // A step or a code on a page of its browser, which opens beside the chat.
            _ if screen.slug.starts_with("asked-page") => {
                use kuvo::stand_in::{page_code, page_step};
                let page = |id: &str, url: &str, title: &str| serde_json::json!({ "targetId": id, "url": url, "title": title, "loading": false, "canGoBack": false, "canGoForward": false, "working": false });
                let asks = match screen.slug {
                    "asked-page-several" => vec![page_step("step", "P"), page_code("P")],
                    "asked-page-gone" => vec![page_step("step", "GONE")],
                    code if code.starts_with("asked-page-code") => vec![page_code("P")],
                    _ => vec![page_step("step", "P")],
                };
                if screen.slug == "asked-page-away" {
                    stand_in.share_setup_lists();
                    stand_in.peer_box("key_devbox").expect("devbox").set_asks("ses_releases", asks);
                } else {
                    stand_in.set_elsewhere(true);
                    stand_in.browser_overview();
                    stand_in.browser_pages(serde_json::json!({ "active": "N", "pages": [page("N", "https://news.example/", "News"), page("P", "https://bank.example/transfer/check", "Security check")] }));
                    stand_in.set_asks("ses_limits", asks);
                }
            },
            "asking-step" => {
                let mut ask = kuvo::stand_in::redis_permission();
                ask["title"] = serde_json::json!("Do one step on bank.example");
                ask["command"] = serde_json::json!(null);
                ask["resources"] = serde_json::json!([]);
                ask["shown"] = serde_json::json!({ "about": "page", "why": "Approve the sign-in on your phone" });
                let choice = |answer: &str, title: &str| serde_json::json!({ "answer": answer, "title": title, "named": null, "placeholder": null, "help": null, "spoken": null });
                ask["choices"] = serde_json::json!([choice("once", "Done"), choice("reject", "I Can’t Now")]);
                stand_in.set_asks("ses_limits", vec![ask]);
            },
            "asking-other" => stand_in.set_asks("ses_limits", vec![serde_json::json!({ "id": "frm_gh", "kind": "other", "session": "ses_limits", "title": "GitHub", "message": "Which repository?", "dismiss": true })]),
            "asking-save-saved" | "asking-save-declined" => landed(&stand_in, screen.slug),
            _ if screen.slug.starts_with("asking-save-") => {
                let mut ask = kuvo::stand_in::vault_ask_to_save(matches!(screen.slug, "asking-save-taken" | "asking-save-kept" | "asking-save-narrow-taken"));
                match screen.slug {
                    "asking-save-kept" => {
                        ask["saveConflict"].as_object_mut().expect("what is taken").remove("replace");
                        ask["saveConflict"]["notice"] = serde_json::json!("“STAGING_API_KEY” is taken. Keep Both saves this as “STAGING_API_KEY (2)”.");
                    }
                    "asking-save-refused" => stand_in.vault_refuses(Some("A value needs at least 4 characters, so Kuvo can hide it in what commands print.")),
                    "asking-save-untold" => stand_in.vault_untold(),
                    "asking-save-sign-in" => {
                        ask["saveItem"]["kind"] = serde_json::json!("sign-in");
                        ask["saveItem"]["usernameLabel"] = serde_json::json!("Username (optional)");
                        ask["saveItem"]["form"]["placeholder"] = serde_json::json!("Password");
                        ask["saveItem"]["form"]["name"] = serde_json::json!("Billing console");
                        ask["saveItem"]["form"]["title"] = serde_json::json!("Save the billing console’s sign-in in your Vault?");
                        ask["shown"]["title"] = ask["saveItem"]["form"]["title"].clone();
                        ask["site"] = serde_json::json!("billing.example.com");
                    }
                    "asking-save-long" => {
                        ask["saveItem"]["form"]["name"] = serde_json::json!("STAGING_DEPLOYMENT_API_KEY_FOR_THE_EUROPEAN_REGION_AND_ITS_NIGHTLY_EMBEDDINGS_REFRESH_WITH_READ_ONLY_ACCESS_TO_BILLING");
                        ask["shown"]["title"] = serde_json::json!("Save the read-only API key of the staging deployment in the European region, which the nightly embeddings refresh uses, in your Vault?");
                        ask["saveItem"]["form"]["title"] = ask["shown"]["title"].clone();
                        ask["message"] = serde_json::json!("The release bot deploys with it from tomorrow, the nightly refresh reads its usage from it, and the billing check compares both before the invoices go out on the first of the month.");
                    }
                    "asking-save-locked" | "asking-save-older" => {
                        let fields = ask.as_object_mut().expect("a card");
                        fields.remove("saveItem");
                        if screen.slug.ends_with("-locked") {
                            ask["note"] = serde_json::json!("This computer’s vault is locked: unlock it to save this.");
                            ask["shown"]["title"] = ask["title"].clone();
                        }
                    }
                    _ => {}
                }
                let mut asks = vec![ask];
                if screen.slug.ends_with("-several") {
                    for (at, kind) in ["an SSH key", "a note"].iter().enumerate() {
                        let mut more = kuvo::stand_in::vault_ask_to_save(false);
                        more["id"] = serde_json::json!(format!("q_more_{at}"));
                        more["title"] = serde_json::json!(format!("Scout asks you to save {kind}"));
                        asks.push(more);
                    }
                }
                stand_in.set_asks("ses_limits", asks);
            },
            "asking-vault" => stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask()]),
            _ => if let Some(has_key) = match screen.slug { "asking-vault-key" => Some(true), "asking-vault-no-key" => Some(false), _ => None } {
                stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_for_key(has_key)]);
            },
            // Its agent waited a minute and goes on: the step says that it asked, and nothing waits.
            _ if screen.slug.starts_with("asking-vault-run-on") => {
                let mut ask = kuvo::stand_in::vault_run_ask(false, true);
                (ask["posted"], ask["shown"]["waits"]) = (true.into(), false.into());
                stand_in.add_message("ses_limits", serde_json::json!({
                    "type": "assistant", "id": "msg_asked", "time": { "created": NOW - 60_000., "completed": NOW - 50_000. },
                    "content": [
                        { "type": "tool", "id": "asked", "name": "kuvo_vault_run", "title": "Asked to run a command with vault values", "state": { "status": "completed", "input": { "command": ask["command"] }, "content": [{ "type": "text", "text": "Asked the user, who hasn't answered yet: nothing was done." }] } },
                        { "type": "text", "text": "The staging index still needs its key, so I asked you for it. Meanwhile I'll write the load test's report." }
                    ]
                }));
                stand_in.set_asks("ses_limits", vec![ask]);
            },
            _ if screen.slug.starts_with("asking-vault-run") && !screen.slug.contains("run-on") => stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_run_ask(screen.slug.ends_with("-long"), !screen.slug.ends_with("-mode"))]),
            // One computer turned down a change held for it, in its words.
            // A queue with many more labels than a menu shows at once.
            _ if screen.slug.starts_with("wq1128-") => {
                let mira = serde_json::json!({ "session": "ses_signup", "name": "Mira" });
                let user = serde_json::json!({ "user": true });
                const HOUR: f64 = 3_600_000.;
                stand_in.work_item_fixture("wqi_243", serde_json::json!({ "status": "done" }), None);
                // (A sub-item in its parent's lane: nested under it on the list.)
                stand_in.work_item_fixture("wqi_234", serde_json::json!({ "relations": [{ "item": "wqi_245", "kind": "parent-of" }] }), None);
                if screen.slug == "wq1128-rows" {
                    // (Two sub-items under one, and one under an issue from outside.)
                    stand_in.work_item_fixture("wqi_234", serde_json::json!({ "relations": [{ "item": "wqi_245", "kind": "parent-of" }, { "item": "wqi_236", "kind": "parent-of" }] }), None);
                    stand_in.work_item_fixture("wqi_233", serde_json::json!({ "relations": [{ "item": "wqi_237", "kind": "parent-of" }] }), None);
                    stand_in.work_item_fixture("wqi_237", serde_json::json!({ "status": "todo" }), None);
                }
                stand_in.work_item_fixture("wqi_231", serde_json::json!({
                    "relations": [
                        { "item": "wqi_243", "kind": "parent-of" },
                        { "item": "wqi_244", "kind": "parent-of" },
                        { "item": "wqi_234", "kind": "related" },
                        { "item": "wqi_232", "kind": "blocked-by" },
                    ],
                    "events": [
                        { "at": NOW - 30. * HOUR, "by": user, "kind": "related", "item": "wqi_243", "relation": "parent-of" },
                        { "at": NOW - 29. * HOUR, "by": user, "kind": "related", "item": "wqi_234", "relation": "related" },
                        { "at": NOW - 6. * HOUR, "by": mira, "kind": "moved", "from": "todo", "to": "in-progress" },
                        { "at": NOW - 6. * HOUR + 1000., "by": mira, "kind": "started" },
                        { "at": NOW - 5.5 * HOUR, "by": user, "kind": "edited", "fields": ["priority"], "values": { "priority": "high" } },
                    ],
                    "notes": [
                        { "at": NOW - 5. * HOUR, "by": user, "text": "The design review is on Thursday: the error copy should match the new tone guide." },
                        { "at": NOW - 4. * HOUR, "by": mira, "text": "Noted. I'll use the shorter wording from the guide.", "replyTo": NOW - 5. * HOUR },
                        { "at": NOW - 2. * HOUR, "by": mira, "text": "The email field keeps its value now. How it looks:\n\n![taken.png](kuvo-attachment:file/taken)" },
                    ],
                    "files": [{ "name": "taken.png", "type": "image/png", "anchor": "taken", "size": 48_000, "at": 7 }],
                }), Some(("taken.png", encode_png(checkout_desktop_image(false)))));
            },
            "queue-edit-pictures" => {
                stand_in.work_item_fixture("wqi_231", serde_json::json!({
                    "body": "The email field should keep its value if the address is taken.\n\n![signup.png](kuvo-attachment:file/signup)\n\nCheck the other fields after submitting.\n\n![signup-wide.png](kuvo-attachment:file/signup-wide)",
                    "files": [{"name": "signup.png", "size": 48_000, "type": "image/png", "anchor": "signup", "at": 1},
                              {"name": "signup-wide.png", "size": 52_000, "type": "image/png", "anchor": "signup-wide", "at": 2}],
                }), Some(("signup.png", encode_png(checkout_desktop_image(false)))));
                stand_in.work_item_fixture("wqi_231", serde_json::json!({}), Some(("signup-wide.png", encode_png(checkout_desktop_image(true)))));
            },
            "queue-item-references" | "queue-item-links" | "queue-item-hover-card" => {
                let body = "Coordinate the error copy with #234 before merging. The page ranked #1.";
                let mention = |body: &str, number: u64| {
                    let tag = format!("#{number}");
                    let start = body.find(&tag).unwrap();
                    serde_json::json!({"start": start, "end": start + tag.len(), "number": number, "item": format!("wqi_{number}")})
                };
                let current_title = "Keep what was typed when the sign-up email is taken";
                let target_title = "Dark mode for the settings page";
                stand_in.work_item_fixture("wqi_234", serde_json::json!({
                    "title": target_title,
                    "body": "Use the new theme tokens throughout Settings. Check the sidebar and permission panels in both appearances.",
                    "status": "in-progress", "priority": "high", "labels": ["lbl_design"],
                    "assignee": {"kind": "bot", "id": "bot_mira", "name": "Mira"},
                    "itemRelations": [{"kind": "mentioned-in", "id": "wqi_231", "number": 231, "title": current_title}],
                    "canLinkItems": true,
                }), None);
                let mut links = vec![serde_json::json!({
                    "kind": "mentions", "id": "wqi_234", "number": 234, "title": target_title,
                })];
                if screen.slug == "queue-item-links" {
                    let post = "Write the launch post, with the three screenshots and the short video from the design review";
                    let post_body = "Include the sign-up fix from #231 in the launch post.";
                    stand_in.work_item_fixture("wqi_235", serde_json::json!({
                        "title": post, "body": post_body, "bodyMentions": [mention(post_body, 231)],
                        "itemRelations": [{"kind": "mentions", "id": "wqi_231", "number": 231, "title": current_title}],
                        "canLinkItems": true,
                    }), None);
                    links.extend([
                        serde_json::json!({"kind": "mentioned-in", "id": "wqi_235", "number": 235, "title": post}),
                        serde_json::json!({"kind": "blocks", "id": "wqi_236", "number": 236, "title": "Nightly builds for the Linux packages"}),
                        serde_json::json!({"kind": "related", "id": "wqi_237", "number": 237, "title": "Get the Lighthouse score above 90"}),
                    ]);
                }
                stand_in.work_item_fixture("wqi_231", serde_json::json!({
                    "title": current_title, "body": body, "bodyMentions": [mention(body, 234)],
                    "itemRelations": links, "canLinkItems": true, "files": [], "links": [], "notes": [],
                }), None);
            },
            "queue-new-many-labels" => stand_in.many_labels(),
            // A machine still joining: just started, waiting (why and when), trying again now.
            _ => if let Some(state) = screen.slug.strip_prefix("small1128-joining-") {
                let state = if state == "started" { "starting" } else { state };
                stand_in.machine_joining("lokum", state, "busy");
            },
            // Computers: only this Mac, and a long list.
            "computers-alone" => stand_in.computers_alone(),
            "computer-rename-taken" => {
                stand_in.setup_roles();
                stand_in.manage_refused("Another of your computers is called studio. Choose another name.");
            },
            "computer-rename" | "computer-remove" | "computer-remove-away" | "computers-removed" => stand_in.setup_roles(),
            // Remove Kuvo (#5111): this Mac, the main computer, and devbox, as each one's box says.
            _ if screen.slug.starts_with("remove-kuvo") => {
                use kuvo::stand_in::areas::removal_sheet;
                stand_in.setup_roles();
                let dirty = screen.slug.starts_with("remove-kuvo-dirty");
                let only = ["remove-kuvo-page", "remove-kuvo-search", "remove-kuvo-only-keep", "remove-kuvo-only-all", "remove-kuvo-stopped", "remove-kuvo-app-stays", "remove-kuvo-done-keep"].contains(&screen.slug);
                let mut this = removal_sheet("Stand-in Mac", (!only).then_some("devbox"), false, true);
                if screen.slug == "remove-kuvo-stopped" {
                    this["problem"] = serde_json::json!("Removing Kuvo here didn’t finish: Kuvo is still running here (server), so nothing was removed. Choose again to go on with it.");
                }
                stand_in.removes_kuvo(this, removal_sheet("devbox", None, dirty, false));
                if only {
                    stand_in.computers_alone();
                }
                if screen.slug == "remove-kuvo-away" {
                    stand_in.more_computers(3);
                }
                if screen.slug == "remove-kuvo-sandbox-page" {
                    stand_in.cloud(r5065_cloud("r5065-standby-page"));
                }
            },
            "computer-remove-away" => stand_in.more_computers(3),
            // Add a Machine, as far as each of its states.
            _ => match screen.slug {
                _ => {}
            },
            "computers-many" => stand_in.more_computers(40),
            // #5368 and #5112: the setup's account, its sandboxes, and its one update.
            _ if screen.slug.starts_with("c2a-") || screen.slug.starts_with("p1") || screen.slug.starts_with("c3-") || screen.slug.starts_with("c4-") => {
                use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
                let three = || vec![
                    Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z").changing(Some("max"), Some("monthly")),
                    Sandbox::new("big-builds", "max", "monthly", "ready", "2027-01-14T00:00:00.000Z"),
                    Sandbox::new("scratch", "starter", "monthly", "starting", "2027-01-03T00:00:00.000Z"),
                ];
                let mut cloud = match screen.slug {
                    slug if slug.starts_with("c4-buy-") => Cloud { sandbox_limit: Some(10), ..Cloud::signed_out() },
                    "p1b-plans" | "p1b-sign-in" | "p1-card-none" | "p1-account-signed-out" | "c2a-away" | "c3-foot-offer" | "c4-plans" | "c4-plans-yearly-three" | "c4-plans-narrow" | "p1-paused-account-signed-out" | "p1-paused-plans-signed-out" | "p1-paused-plans-1440" => Cloud::signed_out(),
                    "p1-paused-plans-signed-in" => Cloud::signed_in(Vec::new(), Licence::None),
                    "p1-paused-plans-granted" => Cloud { granted: Some("starter"), ..Cloud::signed_in(Vec::new(), Licence::None) },
                    "p1b-plans-yearly" | "p1-account-licence" | "p1-own-licence-plans" | "p1-own-licence-plans-narrow" | "p1-own-licence-paying" => Cloud::signed_in(Vec::new(), Licence::Own),
                    "p1b-waiting" | "p1b-declined" | "p1b-plans-picked" | "p1b-hold-open" | "p1b-too-many-holds" => Cloud::signed_in(Vec::new(), Licence::None),
                    _ => Cloud::signed_in(three(), Licence::Included),
                };
                if screen.slug.starts_with("p1-several-") {
                    let mut rented: Vec<Sandbox> = ["builder-1", "builder-2", "builder-3"].map(|name| Sandbox::new(name, "pro", "monthly", "ready", "2027-01-14T00:00:00.000Z").with("builder-1")).into();
                    rented[1].ends = screen.slug == "p1-several-cancelled";
                    cloud = Cloud::signed_in(rented, Licence::Included);
                }
                if screen.slug.starts_with("p1-change-billing") {
                    cloud = Cloud::signed_in(vec![Sandbox::new("ci-runner", "pro", "monthly", "ready", "2027-01-14T00:00:00.000Z")], Licence::Included);
                }
                cloud.refuse_billing |= screen.slug == "p1-change-unread";
                if let Some(spot) = screen.slug.strip_prefix("p1-spot-") {
                    cloud = Cloud::signed_in(Vec::new(), Licence::None);
                    cloud.reservation = Some(match spot {
                        "last-minute" => ("held", Some(48), true),
                        "ended" => ("ended", None, true),
                        "none" => ("none", None, true),
                        "sold-out" => ("ended", None, false),
                        _ => ("held", Some(252), true),
                    });
                    cloud.refuse_state = spot == "offline";
                    match spot {
                        "paid-late" => cloud.checkout = "paid",
                        "expired" => cloud.checkout = "expired",
                        _ => {}
                    }
                }
                if screen.slug == "p1b-declined" {
                    cloud.checkout = "declined";
                }
                // (The box's words for these refusals, as `account_message` in the box says them.)
                cloud.refuse_hold = match screen.slug {
                    "p1b-hold-open" => Some((409, "hold_open", "You already have a checkout open. Finish it in your browser, or try again in an hour.")),
                    "p1b-too-many-holds" => Some((429, "too_many_holds", "You’ve started too many checkouts in a short time. Try again later.")),
                    _ => None,
                };
                let sold = screen.slug.strip_prefix("p1-sold-").and_then(|slug| slug.split('-').next());
                if let Some(sold) = sold {
                    cloud = if screen.slug.ends_with("-signed-out") { Cloud::signed_out() } else { Cloud::signed_in(Vec::new(), Licence::None) };
                    cloud.licence_sold = Some(matches!(sold, "licence" | "both"));
                }
                cloud.paused = matches!(sold, Some("neither" | "licence")) || screen.slug.starts_with("p1-paused") || (screen.slug.starts_with("c4-buy-") && screen.slug.ends_with("-paused"));
                stand_in.cloud(cloud);
                if screen.slug.starts_with("c2a-behind") {
                    stand_in.fleet_phase(0);
                    stand_in.setup_update(serde_json::json!({ "state": "updating", "version": "0.8.0-beta.44", "away": [{ "key": "key_studio", "name": "studio-mini" }], "behind": [{ "key": "key_devbox", "name": "devbox" }],
                        "reason": "devbox is getting 0.8.0-beta.44 now; studio-mini updates when it’s back.", "behindReasons": { "key_devbox": "It’s getting 0.8.0-beta.44 now, and switches with your other computers." } }));
                } else {
                    stand_in.setup_update(serde_json::json!({ "state": "ready", "version": "0.8.1", "away": [{ "key": "key_studio", "name": "studio-mini" }], "behind": [] }));
                }
            },
            _ if screen.slug.starts_with("sandbox-page-") => {
              let devbox = stand_in.peer_box("key_devbox").expect("devbox");
              for computer in [&stand_in, &devbox] {
                  computer.show_vault();
                  computer.set_other_computers(true);
                  for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
                      computer.add_settings_section(section, page);
                  }
              }
              devbox.set_computer(|computer| {
                  computer.rented = true;
                  computer.disk = Some(kuvo_protocol::settings_pages::storage::Disk { free: 61_000_000_000, total: 100_000_000_000, almost_full: false });
              });
              stand_in.set_everywhere(|said| {
                use kuvo::stand_in::settings::Away;
                let away = |key: &str, name: &str, keeps_awake| Away { key: key.into(), name: name.into(), keeps_awake, other_computers: true, waiting: Vec::new() };
                said.aways = vec![away("key_devbox", "Sandbox", None), away("key_studio", "studio-mini", Some(true))];
              });
            },
            _ if screen.slug.starts_with("r5065-") => stand_in.cloud(r5065_cloud(screen.slug)),
            "settings-a-search-apart" => {
                use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
                let sandbox = Sandbox::new("Sandbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z")
                    .saying(serde_json::json!({ "standby": { "words": "Standby · wakes automatically" } }), serde_json::json!({ "reach": "away", "title": "Available" }));
                stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
            },
            _ if screen.slug.starts_with("storage-") => {
                let state = storage_state(screen.slug);
                for (section, page) in kuvo::stand_in::settings::described_pages(state) {
                    stand_in.add_settings_section(section, page);
                }
                let devbox = stand_in.peer_box("key_devbox").expect("devbox");
                let (listed, _) = kuvo::stand_in::settings::described_pages(state).into_iter().find(|(section, _)| section["id"] == "storage").expect("Storage");
                devbox.add_settings_section(listed, kuvo::stand_in::settings::storage::page(Storage::MoreKinds, "devbox", false));
                if screen.slug == "storage-older-kuvo" {
                    devbox.before_room();
                }
            },
            _ if screen.slug.starts_with("settings-row-") => {
                // Git, Worktrees, Storage and Archived Sessions from the box's own definitions
                // (`kuvo_protocol::settings_pages`), with made-up values.
                for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
                    stand_in.add_settings_section(section, page);
                }
            },
            _ if screen.slug.starts_with("settings1129-") || screen.slug.starts_with("tabs5807-") => {
                // Every tab filled: Git, Worktrees and Storage as the box describes them,
                // agents and the vault.
                for (section, page) in kuvo::stand_in::settings::described_pages(Storage::Usual) {
                    stand_in.add_settings_section(section, page);
                }
                stand_in.show_agents();
                stand_in.show_vault();
            },
            "settings-a-kinds" => {
                let (section, page) = kuvo::stand_in::settings::every_kind();
                stand_in.add_settings_section(section, page);
                // (A row of a kind from a newer box among them, as its test has it.)
                stand_in.newer_than_today();
            },
            _ if screen.slug.starts_with("settings-this-mac") => {
                use kuvo::stand_in::permissions::Permissions;
                if matches!(screen.slug, "settings-this-mac" | "settings-this-mac-allowed" | "settings-this-mac-narrow") {
                    stand_in.setup_update(serde_json::json!({
                        "state": "up-to-date", "version": kuvo::stand_in::areas::HERE_KUVO, "behind": [], "away": []
                    }));
                }
                // Put off the prompts so the Overview shows just its permission rows.
                let later = vec!["screenRecording".to_owned(), "accessibility".to_owned(), "fullDiskAccess".to_owned()];
                match screen.slug {
                    "settings-this-mac-attention" | "settings-this-mac-narrow" => {
                        stand_in.set_permissions(|permissions| *permissions = Permissions { accessibility: true, later, ..Permissions::nothing_allowed() });
                    }
                    "settings-this-mac" => stand_in.set_permissions(|permissions| *permissions = Permissions { later, ..Permissions::nothing_allowed() }),
                    _ => stand_in.set_permissions(|permissions| *permissions = Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..Permissions::nothing_allowed() }),
                }
            },
            _ if screen.slug.starts_with("settings5772-") => {
                use kuvo::stand_in::permissions::Permissions;
                let later = vec!["screenRecording".to_owned(), "accessibility".to_owned(), "fullDiskAccess".to_owned()];
                stand_in.set_elsewhere(true);
                stand_in.set_computer_name("mini-local");
                stand_in.set_permissions(|permissions| *permissions = Permissions { accessibility: true, later, ..Permissions::nothing_allowed() });
                stand_in.set_computer(|computer| {
                    computer.nobody_at_screen = screen.slug.ends_with("-nobody");
                    // (Opened a moment ago, and nobody is signed in there now.)
                    if screen.slug.contains("-opened-then-") {
                        computer.opened_panes = vec!["fullDiskAccess".into()];
                    }
                });
            },
            "settings-a-unreached" => stand_in.forget_peers(),
            _ if screen.slug.starts_with("standby-") => {
                stand_in.share_setup_lists();
                // (Its conversation was read here before it slept.)
                kuvo::conversation::read_now(&kuvo_box::BoxClient::new(stand_in.clone()), "ses_invoices").expect("the conversation");
                devbox_away(&stand_in, true);
                stand_in.hold_wakes();
            },
            _ if screen.slug.starts_with("asleep-") => {
                stand_in.share_setup_lists();
                if screen.slug.starts_with("asleep-move-") {
                    // (Its page is read here before it sleeps: `asleep_after`.)
                    bot_on_devbox_setup(&stand_in, "asleep");
                    let owner = stand_in.peer_box("key_devbox").expect("devbox");
                    owner.set_move_scenario(MoveScenario::Ready);
                    if screen.slug.starts_with("asleep-move-sessions") {
                        owner.set_move_sessions(mira_sessions(if screen.slug.ends_with("-again") { "bot-move-sessions-staying" } else { "bot-move-sessions-on" }));
                        owner.keep_move_sessions(mira_sessions("bot-move-sessions-on"));
                    }
                }
                if !screen.slug.starts_with("asleep-move-") {
                    devbox_away(&stand_in, true);
                }
                stand_in.hold_wakes();
            },
            _ if screen.slug.starts_with("bot-move-") => {
                stand_in.set_move_scenario(match screen.slug {
                    "bot-move-moving" | "bot-move-place-moving" | "bot-move-place-pinned-moving" => MoveScenario::Copying,
                    "bot-move-menu-busy" => MoveScenario::Busy,
                    "bot-move-failed" | "bot-move-failed-notifications" => MoveScenario::Failed,
                    "bot-move-sides-confirm-5645" | "bot-move-sides-menu-5645" => MoveScenario::SideChats,
                    _ => MoveScenario::Ready,
                });
                if screen.slug.starts_with("bot-move-sessions-") {
                    stand_in.set_move_sessions(mira_sessions(screen.slug));
                }
                if screen.slug.starts_with("bot-move-place-pinned") {
                    stand_in.change_bots(|bots| bots.pins = Some(vec!["bot_mira".into(), "bot_docs".into()]));
                }
                if matches!(screen.slug, "bot-move-place-there" | "bot-move-place-pinned-there") {
                    let owner = stand_in.peer_box("key_devbox").expect("devbox");
                    owner.add_bot("bot_mira", "Mira", serde_json::json!({ "color": "sky", "shape": "round", "face": "calm" }));
                    stand_in.move_bot("bot_mira", "devbox");
                }
            },
            _ if screen.slug.starts_with("bot-page-there-") => {
                use serde_json::json;
                let owner = stand_in.peer_box("key_devbox").expect("devbox");
                stand_in.move_bot("bot_docs", "devbox");
                owner.add_bot("bot_docs", "Docs", json!({ "color": "mint", "shape": "round", "face": "calm" }));
                owner.bots_readable(!matches!(screen.slug, "bot-page-there-failed" | "bot-page-there-retrying" | "bot-page-there-offline"));
                if screen.slug == "bot-page-there-offline" {
                    stand_in.bot_computer_away("bot_docs", Some(NOW - 3_600_000.));
                }
            },
            "bot-edit-long-personality" | "bot-edit-personality-picker" => {
                BoxClient::new(stand_in.clone()).change_bot("bot_mira", &kuvo_box::bots::BotChange {
                    personality: Some(Some("custom.pirate".into())),
                    ..Default::default()
                })?;
            },
            _ if screen.slug.starts_with("bot-wake-") => {
                use serde_json::json;
                let waking = screen.slug == "bot-wake-row-waking";
                let now = if waking {
                    json!({ "working": 1, "asking": 0, "waking": true, "state": "working", "since": NOW })
                } else {
                    json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW })
                };
                stand_in.set_bot_now("bot_mira", now);
                let count = match screen.slug {
                    "bot-wake-row-none" | "bot-wake-list-empty" => 0,
                    "bot-wake-list-many" => 9,
                    _ => 1,
                };
                let notes = ["Review the deployment", "Check the staging error rate", "Draft the Friday release notes", "Review signup conversion", "Run the accessibility audit", "Check links in the help center", "Review pending translations", "Send the weekly traffic summary", "Check the production backup"];
                let wakes = notes.iter().take(count).enumerate().map(|(index, note)| {
                    let summary = if screen.slug == "bot-wake-list-long-note" {
                        "Review this morning’s rollout across all regions, compare signup conversion with the last successful release, check the error rate for each browser and flag the steps that need another look."
                    } else { note };
                    let mut wake = json!({ "id": format!("wake{index}"), "due": NOW / 1000. + 180. + index as f64 * 3600., "summary": summary, "cancelKey": format!("wake{index}") });
                    if index % 2 == 0 {
                        wake["every"] = json!("1d");
                    }
                    wake
                }).collect();
                let watches = if count > 1 { vec![json!({ "letters": "ci", "every": "30m", "summary": "Watch the CI checks", "next": NOW / 1000. + 900. })] } else { Vec::new() };
                stand_in.set_bot_wakes("bot_mira", wakes, watches);
            },
            "bot-waiting" => stand_in.refuse_bot_edit("bot_scout", "studio-mini", "studio-mini has no personality “Ship’s Cook”."),
            _ if screen.slug.starts_with("panel-browser") => {
                stand_in.set_elsewhere(true);
                if matches!(screen.slug, "panel-browser-tabs" | "panel-browser-titles" | "panel-browser-new") {
                    stand_in.browser_overview();
                }
                stand_in.browser_zooms();
                if screen.slug == "panel-browser-passkey" {
                    let card = kuvo_protocol::browser::passkey_card(&serde_json::json!({
                        "id":"browser_fixture", "session":"ses_signup", "host":"http://localhost",
                        "kind":"action", "instruction":"Finish signing in, then choose Done.", "passkey":true
                    })).expect("a pending browser request");
                    stand_in.set_asks("ses_signup", vec![serde_json::json!(card)]);
                }
                if screen.slug == "panel-browser-titles" {
                    let mut icon = image::RgbImage::from_pixel(64, 64, image::Rgb([58, 96, 187]));
                    fill_circle(&mut icon, 32, 32, 18, [245, 231, 163]);
                    stand_in.browser_icon("example.test", encode_png(icon));
                    stand_in.browser_pages(serde_json::json!({"active":"P","pages":[
                        {"targetId":"P","url":"http://localhost:3000/signup","title":"😀 A guide to publishing your first illustrated book for children","pinned":true},
                        {"targetId":"Q","url":"https://example.test/archive/editions/illustrated-books/all","title":"IllustratedBooks".repeat(8),"loading":true},
                        {"targetId":"R","url":"https://books.example/","title":"مكتبة الكتب المصورة 😀 للأطفال واليافعين في العالم العربي","loading":true}
                    ]}));
                } else {
                    stand_in.browser_pages(serde_json::json!({ "active": "P", "pages": [{ "targetId": "P", "url": "http://localhost:3000/signup", "title": "", "loading": false, "canGoBack": true, "canGoForward": false, "working": false }] }));
                }
            },
            _ if screen.slug.starts_with("panel-") => {
                use serde_json::json;
                if screen.slug == "panel-filled-asking" {
                    stand_in.set_facts("ses_signup", |facts| facts["asked"] = json!(NOW - 20_000.));
                }
                stand_in.set_background("ses_signup", json!({
                    "commands": [{ "id": "sh_dev", "command": "bun run dev", "started": NOW - 95_000.0, "folder": kuvo::stand_in::git::website() }],
                    "subagents": [],
                }), &[("sh_dev", "$ next dev --turbopack\n▲ Next.js 15.3.1 (Turbopack)\n- Local:   http://localhost:3000\n\n✓ Ready in 612ms\n○ Compiling /signup …\n✓ Compiled /signup in 184ms\nPOST /api/signup 409 in 19ms\nPOST /api/signup 201 in 31ms")]);
                let day = 86_400_000.0;
                let done: Vec<_> = [("ses_d1", "Check 409 retry path"), ("ses_limits", "Audit email rate limits"), ("ses_d3", "Scan signup tests"), ("ses_d4", "Verify focus ring order"), ("ses_d5", "Compare OAuth conflicts"), ("ses_d6", "Read Postgres error codes")]
                    .iter()
                    .map(|(session, title)| json!({ "session": session, "title": title, "started": NOW - 3.0 * day, "ended": NOW - 3.0 * day + 18_000.0, "state": "finished", "model": "Claude Sonnet 4.6" }))
                    .collect();
                stand_in.set_subagents_done("ses_signup", done);
            },
            // A side chat: a session of its own beside the conversation, mid-answer or answered.
            _ if screen.slug.starts_with("model-picker-side") || matches!(screen.slug, "mode-once-side" | "panel-side-chat" | "side-chat-working-5639" | "side-chat-picture-5639") || screen.slug.starts_with("floating-composer-side") => {
                use base64::Engine as _;
                let picture = (screen.slug == "side-chat-picture-5639").then(|| serde_json::json!({ "mime": "image/png", "name": "signup-error.png", "source": { "type": "uri", "uri": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(side_chat_png(true))) } }));
                stand_in.add_side_chat_example("ses_signup", "ses_side_shot", NOW - 600_000., screen.slug == "side-chat-working-5639", picture);
            },
            "side-chat-tabs-5643" => {
                stand_in.add_side_chat_example("ses_signup", "ses_side_shot", NOW - 600_000., false, None);
                stand_in.add_side_chat("ses_signup", "ses_side_long", "Which sign-up errors keep what was typed, and which clear the field?", false, Vec::new(), NOW - 900_000.);
            },
            "panel-bot-side-chat" => stand_in.add_side_chat_example("ses_mira", "ses_mira_side", NOW - 600_000., false, None),
            "session-menu-held" => stand_in.hold_session("ses_dark", Some("Moving to Studio…")),
            "outputs-popover-full" | "outputs-popover-collapsed" | "outputs-popover-loading" => {
                use serde_json::json;
                stand_in.set_background("ses_signup", json!({
                    "commands": [{ "id": "sh_dev", "command": "npm run dev", "started": NOW - 12. * 60_000. }],
                    "subagents": [
                        { "session": "ses_sub0", "title": "Check the signup forms", "since": NOW - 60_000., "model": "GPT-5.4" },
                        { "session": "ses_sub1", "title": "Run the browser tests", "since": NOW - 30_000., "model": "Claude Sonnet 4.6" },
                    ],
                }), &[]);
                stand_in.set_subagents_done("ses_signup", ["Claude Opus 4.6", "GPT-5.4", "Gemini 3 Pro", "Claude Sonnet 4.6", "GPT-5.4", "Claude Sonnet 4.6"].iter().enumerate().map(|(ix, model)| json!({
                    "session": format!("ses_done{ix}"), "title": format!("Finished check {ix}"), "started": NOW - 3_600_000., "ended": NOW - 600_000., "state": "finished", "model": model,
                })).collect());
                let mini = |r: u8, g: u8, b: u8| {
                    let img = image::RgbImage::from_fn(240, 150, |x, y| if y < 18 { image::Rgb([r / 2, g / 2, b / 2]) } else if x > 20 && x < 220 && y > 40 && y < 110 { image::Rgb([r, g, b]) } else { image::Rgb([236, 238, 242]) });
                    let mut out = std::io::Cursor::new(Vec::new());
                    img.write_to(&mut out, image::ImageFormat::Png).expect("png");
                    out.into_inner()
                };
                for (ix, (name, colour)) in [("insights-overview-light.png", (64u8, 132u8, 240u8)), ("insights-overview-dark.png", (40, 44, 60)), ("signup-narrow.png", (236, 120, 80))].iter().enumerate() {
                    stand_in.add_output("ses_signup", json!({
                        "id": format!("art_img_{ix:021}"), "path": format!("/Users/sam/Projects/website/shots/{name}"), "name": name,
                        "kind": "image", "type": "image/png", "latest": { "n": 1 }
                    }), &mini(colour.0, colour.1, colour.2));
                }
                for (ix, path) in ["/Users/sam/Projects/website/src/fleet.rs", "/Users/sam/Projects/website/tests/fleet.rs", "/Users/sam/Projects/website/notes/signup-review.md"].iter().enumerate() {
                    let name = path.rsplit('/').next().unwrap();
                    stand_in.add_output("ses_signup", json!({
                        "id": format!("art_doc_{ix:021}"), "path": path, "name": name,
                        "kind": if name.ends_with(".md") { "document" } else { "code" }, "type": "text/plain", "latest": { "n": 1 }
                    }), b"// fleet");
                }
                stand_in.add_side_chat("ses_signup", "ses_side_a", "Why does 23505 mean the email is taken?", false, Vec::new(), NOW - 300_000.0);
                stand_in.add_side_chat("ses_signup", "ses_side_b", "Find three random Mac photos", true, Vec::new(), NOW - 60_000.0);
                stand_in.set_queue("ses_signup", vec![]);
            },
            _ if screen.slug.starts_with("activity-summarize") => {
                use serde_json::json;
                let session = if screen.slug == "activity-summarize-unmeasured" { "ses_recipes" } else { "ses_signup" };
                let own = screen.slug == "activity-summarize-near";
                let unmeasured = screen.slug == "activity-summarize-unmeasured";
                stand_in.set_summarize(session, json!({
                    "kind":"text", "label":"Summarize at", "suffix":"k", "placeholder":"400k",
                    "value":if own { "200" } else { "" }, "can":true, "canFollow":own, "followTitle":"Follow Settings",
                    "line":if own { "Summarizes at 200k" } else if unmeasured { "Summarizes at 400k or sooner" } else { "400k exceeds model limit" },
                    "effective":own.then_some(200000)
                }));
                if !unmeasured {
                    stand_in.set_context(session, json!({ "used": 196000, "window": 258400, "summarizeAt":own.then_some(200000) }));
                }
            },
            _ if screen.slug.starts_with("activity-context") || screen.slug.starts_with("activity1127-") || screen.slug.starts_with("activity1130-") => {
                use serde_json::json;
                let busy = screen.slug.starts_with("activity1127-") || screen.slug.starts_with("activity1130-busy");
                let quiet = screen.slug == "activity-context-quiet" || screen.slug.starts_with("activity1130-quiet");
                let (used, session) = match screen.slug { _ if quiet => (if screen.slug == "activity-context-quiet" { 12_000 } else { 48_000 }, "ses_recipes"), _ if busy => (182_000, "ses_signup"), _ => (184_000, "ses_signup") };
                if screen.slug.starts_with("activity1130-quiet") {
                    for (id, name, kind, mime) in [("art_q01", "drafts-1130/index.html", "document", "text/html"), ("art_q02", "usage.png", "image", "image/png")] {
                        let bytes = if kind == "image" {
                            let mut out = std::io::Cursor::new(Vec::new());
                            image::RgbImage::from_pixel(240, 152, image::Rgb([96, 140, 220])).write_to(&mut out, image::ImageFormat::Png).expect("png");
                            out.into_inner()
                        } else { b"<!doctype html>".to_vec() };
                        stand_in.add_output("ses_recipes", json!({ "id": id, "path": format!("/Users/sam/Projects/recipes/{name}"), "name": name, "kind": kind, "type": mime, "latest": { "n": 1 } }), &bytes);
                    }
                }
                stand_in.set_context(session, json!({ "used": used, "window": 1_000_000, "summarizeAt": 400_000 }));
                if session == "ses_signup" && !busy {
                    let titles: &[(&str, &str)] = &[("Check the signup forms", "working"), ("Run the browser tests", "working")];
                    let sessions: Vec<_> = titles.iter().enumerate().map(|(ix, (title, state))| json!({ "session": format!("ses_w{ix}"), "title": title, "state": state, "provider": "claude-code" })).collect();
                    let asking = titles.iter().filter(|(_, state)| *state == "asking").count();
                    let commands: Vec<_> = ["npm run dev"]
                        .iter().enumerate().map(|(ix, command)| json!({ "id": format!("sh_{ix}"), "command": command, "started": NOW - 6. * 60_000. })).collect();
                    stand_in.set_background("ses_signup", json!({ "commands": commands, "subagents": [], "activity": { "working": titles.len() - asking, "asking": asking, "sessions": sessions } }), &[]);
                    for ix in 0..3 {
                        let name = ["signup-review.md", "fleet.rs", "rate-limits.csv"][ix % 3];
                        stand_in.add_output("ses_signup", json!({
                            "id": format!("art_ctx_{ix:021}"), "path": format!("/Users/sam/Projects/website/notes/{ix}-{name}"), "name": format!("{ix}-{name}"),
                            "kind": "document", "type": "text/plain", "latest": { "n": 1 }
                        }), b"notes");
                    }
                }
            },
            "outputs-copy-went" | "outputs-copy-went-picture" => {
                for name in ["pricing-notes.md", "pricing.png"] { stand_in.add_output("ses_signup", copy_went(name), b""); }
            },
            "outputs5505-totals" => {
                use serde_json::json;
                stand_in.enable_output_kind_filter();
                let png = |r: u8, g: u8, b: u8| {
                    let mut out = std::io::Cursor::new(Vec::new());
                    image::RgbaImage::from_pixel(160, 100, image::Rgba([r, g, b, 255])).write_to(&mut out, image::ImageFormat::Png).expect("a picture");
                    out.into_inner()
                };
                for ix in 0..260 {
                    stand_in.add_output("ses_signup", json!({
                        "id": format!("art_doc_{ix:020}"), "path": format!("/Users/sam/Projects/website/notes/note-{ix}.md"), "name": format!("note-{ix}.md"),
                        "kind": "document", "type": "text/markdown", "latest": { "n": 1 }
                    }), b"notes");
                }
                for ix in 0..40u8 {
                    stand_in.add_output("ses_signup", json!({
                        "id": format!("art_img_{ix:020}"), "path": format!("/Users/sam/Projects/website/shots/pic-{ix}.png"), "name": format!("pic-{ix}.png"),
                        "kind": "image", "type": "image/png", "latest": { "n": 1 }
                    }), &png(60 + ix * 4, 120, 220 - ix * 3));
                }
            },
            "conversation-activity-pictures" => {
                use serde_json::json;
                let png = |r: u8, g: u8, b: u8| {
                    let mut out = std::io::Cursor::new(Vec::new());
                    image::RgbaImage::from_pixel(160, 100, image::Rgba([r, g, b, 255])).write_to(&mut out, image::ImageFormat::Png).expect("a picture");
                    out.into_inner()
                };
                let shown = |n: usize, path: &str| json!({ "type": "tool", "id": format!("prt_{n}"), "name": "kuvo-browser_show_file", "state": { "status": "completed", "input": { "path": path }, "content": [] } });
                stand_in.add_message("ses_signup", json!({ "type": "assistant", "id": "msg_pics", "time": { "created": NOW - 50_000.0, "completed": NOW - 40_000.0 }, "agent": "build", "finish": "stop", "content": [
                    shown(0, "/Users/sam/Projects/website/shots/signup.png"), shown(1, "/Users/sam/Projects/website/shots/errors.png"), shown(2, "/Users/sam/Projects/website/shots/mobile.png"),
                ] }));
                for (name, (r, g, b)) in [("signup", (96, 140, 220)), ("errors", (220, 120, 96)), ("mobile", (110, 190, 140))] {
                    stand_in.put_file(&format!("/Users/sam/Projects/website/shots/{name}.png"), png(r, g, b));
                }
                stand_in.set_session_wakes("ses_signup",
                    vec![json!({ "id": "deploy", "due": NOW / 1000. + 1800., "summary": "Check the signup deploy", "cancelKey": "deploy" })],
                    vec![json!({ "letters": "ci", "next": NOW / 1000. + 300., "every": "5m", "summary": "Watch the build on main" })]);
            },
            "conversation-activity-popover" | "conversation-header-running" => {
                use serde_json::json;
                let commands: Vec<_> = ["npm run dev", "npx vitest --watch", "tail -f logs/signup.log"].iter().enumerate()
                    .map(|(index, command)| json!({ "id": format!("sh_{index}"), "command": command, "started": NOW })).collect();
                let subagents: Vec<_> = ["Check the signup forms", "Run the browser tests", "Review the report"].iter().enumerate()
                    .map(|(index, title)| json!({ "session": format!("ses_sub{index}"), "title": title, "since": NOW })).collect();
                stand_in.set_background("ses_signup", json!({ "commands": commands, "subagents": subagents }), &[]);
                for (index, (provider, model)) in [("codex-cli", "gpt-6"), ("codex-cli", "gpt-6"), ("claude-code", "opus")].iter().enumerate() {
                    stand_in.set_model_state(&format!("ses_sub{index}"), json!({
                        "model": { "providerID": provider, "id": model }, "runs": true
                    }));
                }

                stand_in.add_output("ses_signup", json!({
                    "id": "art_000000000000000000000001", "path": "/tmp/signup-review.md", "name": "signup-review.md",
                    "kind": "document", "type": "text/markdown", "latest": { "n": 1 }
                }), b"# Signup review");
                stand_in.add_output("ses_signup", json!({
                    "id": "art_000000000000000000000002", "path": "/tmp/signup-preview.svg", "name": "signup-preview.svg",
                    "kind": "image", "type": "image/svg+xml", "latest": { "n": 1 }
                }), include_bytes!("../../../assets/icons/activity.svg"));
                stand_in.set_queue("ses_signup", vec![]);
            },
            "sessions-all-computers" | "sessions-computer-updating" | "sessions-computer-away" | "runs-on" | "runs-on-open" => {
                stand_in.share_setup_lists();
                match screen.slug {
                    "runs-on" | "runs-on-open" => stand_in.setup_away("key_devbox", NOW - 3.0 * 3_600_000.0, false),
                    "sessions-computer-updating" => stand_in.setup_away("key_devbox", NOW - 90_000.0, true),
                    "sessions-computer-away" => stand_in.setup_away("key_devbox", NOW - 3.0 * 3_600_000.0, false),
                    _ => {}
                }
            },
            // (The box still reading its first figures.)
            slug if slug.starts_with("insights-large") => stand_in.set_insights(kuvo::stand_in::insights::Sample::Large),
            "insights-loading" => stand_in.set_insights(kuvo::stand_in::insights::Sample::Reading),
            // (Another computer's latest on its way, and those that are offline.)
            "insights-computers-updating" => stand_in.set_insights(kuvo::stand_in::insights::Sample::ComputersUpdating),
            "insights-computer-away" => stand_in.set_insights(kuvo::stand_in::insights::Sample::ComputersAway(1)),
            // (A rented one that sleeps: all it used is here, or is from when it was last heard.)
            "insights-asleep" => stand_in.set_insights(kuvo::stand_in::insights::Sample::Full),
            "insights-asleep-late" => stand_in.set_insights(kuvo::stand_in::insights::Sample::ComputerAsleep { heard: true }),
            "insights-asleep-never" => stand_in.set_insights(kuvo::stand_in::insights::Sample::ComputerAsleep { heard: false }),
            "insights-computers-away" | "insights-computers-away-narrow" => stand_in.set_insights(kuvo::stand_in::insights::Sample::ComputersAway(2)),
            "bot-chat-computer-away" | "bot-chat-computer-updating" | "bot-chat-computer-back" => {
                stand_in.share_setup_lists();
                stand_in.move_bot("bot_release", "devbox");
                stand_in.set_elsewhere_session("bot_release", "ses_releases");
                if screen.slug == "bot-chat-computer-away" {
                    // (Read here while devbox answered, then it went off five minutes ago.)
                    stand_in.carry("key_devbox", "ses_releases");
                    stand_in.peer_box("key_devbox").expect("devbox").set_down(true);
                    stand_in.setup_away("key_devbox", NOW - 5.0 * 60_000.0, false);
                    stand_in.bot_computer_away("bot_release", Some(NOW - 5.0 * 60_000.0));
                }
                if screen.slug == "bot-chat-computer-updating" {
                    // (Quiet for a minute; its last switch took two and a half.)
                    stand_in.carry("key_devbox", "ses_releases");
                    stand_in.peer_box("key_devbox").expect("devbox").set_down(true);
                    stand_in.setup_away("key_devbox", NOW - 60_000.0, true);
                    stand_in.setup_back_at("key_devbox", NOW + 90_000.0);
                    stand_in.bot_computer_updating("bot_release", true);
                }
            },
            "bots-computer-away" => {
                stand_in.move_bot("bot_release", "studio-mini");
                stand_in.bot_computer_away("bot_release", Some(NOW - 3.0 * 3_600_000.0));
            },
            "bots-sessions-unreachable" => {
                stand_in.sessions_readable(false);
                stand_in.set_bot_now("bot_mira", serde_json::json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW }));
                stand_in.set_bot_now("bot_inbox", serde_json::json!({ "working": 1, "asking": 0, "state": "working", "since": NOW }));
                stand_in.add_bot("bot_build", "Build Runner", serde_json::json!({ "color": "mint", "shape": "round", "face": "calm" }));
                stand_in.add_bot("bot_review", "Review Helper", serde_json::json!({ "color": "orange", "shape": "capsule", "face": "bright" }));
            },
            "calm-sessions-many" => {
                for (ix, id) in ["ses_dark", "ses_lighthouse", "ses_push", "ses_webhook"].iter().enumerate() {
                    stand_in.set_facts(id, |facts| facts["asked"] = serde_json::json!(NOW - (10. + ix as f64) * 86_400_000.));
                }
            },
            "calm-bots" | "calm-bots-compact" => {
                stand_in.list_group_chats(&[
                    ("group_chat_design", "Design review", serde_json::json!({ "waitsForYou": 1 })),
                    ("group_chat_planning", "Weekly planning", serde_json::json!({ "activity": "Release Captain: The week is planned. Backups move to Sunday." })),
                ]);
            },
            "calm-reply" => {
                use serde_json::json;
                stand_in.add_message("ses_dark", json!({ "type": "user", "id": "calm_u", "time": { "created": NOW - 60_000. }, "text": "Why is the export slow, and can we fix it before Friday?" }));
                stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "calm_a", "time": { "created": NOW - 59_000., "completed": NOW - 50_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "tool", "id": "calm_t1", "name": "read", "state": { "status": "completed", "input": { "filePath": "/w/totals.rs" }, "content": [] } },
                    { "type": "tool", "id": "calm_t2", "name": "shell", "state": { "status": "completed", "input": { "command": "cargo bench export" }, "content": [] } },
                    { "type": "text", "text": "The export reads every order twice. The second read isn’t needed, and removing it takes the export from 41 to 6 seconds.\n\n# What’s slow\n\nEach page asks for its orders, then `totals.rs` asks for the same orders again to add them up. With 80 pages that’s 160 reads.\n\n## The fix\n\n1. Add up the totals while the pages are read.\n2. Keep the old path for exports already running.\n3. Delete it next release.\n\n### What I checked\n\nTotals match on all 212 past exports. **One rounding difference** of 0.01 was already there." }
                ] }));
            },
            "bots-resting-sessions-work" | "bots-resting-sessions-work-compact" => {
                use serde_json::json;
                // (Mira's session thinks, Release Captain's asks, and Inbox Keeper thinks itself.)
                stand_in.set_bot_now("bot_mira", json!({ "working": 1, "asking": 0, "thinking": 1, "state": "idle", "since": NOW - 90_000. }));
                stand_in.set_bot_now("bot_inbox", json!({ "working": 1, "asking": 0, "thinking": 1, "state": "thinking", "since": NOW - 90_000. }));
                stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 60_000. }));
                stand_in.set_bot_now("bot_docs", json!({ "working": 0, "asking": 0, "state": "idle", "finished": NOW - 3_600_000., "since": NOW - 3_600_000. }));
            },
            "bots-sidebar-states" | "bots-compact-states" => {
                use serde_json::json;
                let client = BoxClient::new(stand_in.clone());
                for (id, color, shape, face) in [
                    ("bot_mira", "sky", "round", "happy"),
                    ("bot_inbox", "coral", "squircle", "curious"),
                    ("bot_release", "lime", "pebble", "wink"),
                    ("bot_docs", "violet", "gem", "calm"),
                ] {
                    let _ = client.change_bot(id, &kuvo_box::bots::BotChange {
                        look: Some(kuvo_box::areas::Look { color: color.into(), shape: shape.into(), face: face.into(), material: None }),
                        ..Default::default()
                    });
                }
                stand_in.set_bot_now("bot_mira", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 60_000. }));
                stand_in.set_bot_now("bot_inbox", json!({ "working": 1, "asking": 0, "state": "working", "since": NOW - 90_000. }));
                stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW - 3_600_000. }));
                stand_in.set_bot_wakes("bot_release", vec![json!({
                    "id": "wake_rel", "due": NOW / 1000. + 3. * 3600., "every": "1d",
                    "summary": "Check Friday beta readiness", "cancelKey": "wake_rel"
                })], Vec::new());
                stand_in.add_bot("bot_ops", "Ops Watcher", json!({ "color": "orange", "shape": "capsule", "face": "bright" }));
                stand_in.set_bot_now("bot_ops", json!({ "working": 0, "asking": 0, "blocked": 1, "blockedBy": "limit", "state": "blocked", "since": NOW - 120_000. }));
            },
            _ if screen.slug.starts_with("activity-case-") => kuvo::stand_in::activity_cases::set(&stand_in, &screen.slug["activity-case-".len()..], NOW),
            _ if screen.slug.starts_with("activity-morning") => kuvo::stand_in::activity_cases::set(&stand_in, if screen.slug.ends_with("many") { "morning-many" } else { "morning" }, NOW),
            _ if screen.slug.starts_with("activity-older-") || screen.slug.starts_with("subagents-older-") => {
                SHOT.with(|shot| shot.set(screen.slug));
                kuvo::stand_in::activity_cases::set(&stand_in, "thousands", NOW);
                stand_in.older_rows_fail(screen.slug.ends_with("failed"));
                if screen.slug.ends_with("behind") { stand_in.set_lacks(&[kuvo_box::background::PAGES]); }
            },
            _ if screen.slug.starts_with("paused-checks") => {
                SHOT.with(|shot| shot.set(screen.slug));
                kuvo::stand_in::activity_cases::set(&stand_in, "busy", NOW);
                paused_wakes(&stand_in, screen.slug);
            },
            _ if screen.slug.starts_with("activity-list-") || screen.slug.starts_with("activity-point-") => kuvo::stand_in::activity_cases::set(&stand_in, "busy", NOW),
            "activity-list-when-back" => kuvo::stand_in::activity_cases::set(&stand_in, "when-back", NOW),
            _ if screen.slug.starts_with("activity-many-bot") => kuvo::stand_in::activity_many::bot(&stand_in, "bot_mira", "ses_mira", NOW),
            _ if screen.slug.starts_with("activity-many") && !screen.slug.starts_with("activity-many-bot") => kuvo::stand_in::activity_many::conversation(&stand_in, "ses_signup", NOW),
            _ if screen.slug.starts_with("activity1127-") || screen.slug.starts_with("activity1130-busy") => {
                use serde_json::json;
                // A busy conversation: images and files it made, sessions at work and finished,
                // subagents at work and done, side chats, and commands left running.
                let still = |dark: bool, accent: [u8; 3]| -> Vec<u8> {
                    let bg = if dark { [24u8, 25, 29] } else { [246u8, 246, 248] };
                    let img = image::RgbImage::from_fn(240, 152, |x, y| image::Rgb(if y > 30 && y < 120 && x > 24 && x < 216 { if (y / 12) % 2 == 0 { accent } else { bg } } else { bg }));
                    let mut out = std::io::Cursor::new(Vec::new());
                    img.write_to(&mut out, image::ImageFormat::Png).expect("png");
                    out.into_inner()
                };
                let items: Vec<(&str, &str, &str, &str, Vec<u8>)> = vec![
                    ("art_a01", "signup-light.png", "image", "image/png", still(false, [10, 122, 255])),
                    ("art_a02", "signup-dark.png", "image", "image/png", still(true, [79, 156, 245])),
                    ("art_a03", "signup-narrow.png", "image", "image/png", still(false, [46, 158, 91])),
                    ("art_a04", "signup-review.md", "document", "text/markdown", b"# Review".to_vec()),
                    ("art_a05", "rate-limits.csv", "download", "text/csv", b"ts,limit\n".to_vec()),
                    ("art_a06", "SignupForm.tsx", "code", "text/plain", b"export {}".to_vec()),
                ];
                for (id, name, kind, mime, bytes) in items {
                    stand_in.add_output("ses_signup", json!({ "id": id, "path": format!("/Users/sam/Projects/website/notes/{name}"), "name": name, "kind": kind, "type": mime, "latest": { "n": 1 } }), &bytes);
                }
                let sessions = [("ses_w0", "Check the signup forms", "working", "claude-code"), ("ses_w1", "Inspect the email rate limits", "asking", "codex-cli"), ("ses_w2", "Run the browser tests", "working", "claude-code")];
                let rows: Vec<_> = sessions.iter().map(|(id, title, state, provider)| json!({ "session": id, "title": title, "state": state, "provider": provider })).collect();
                let commands: Vec<_> = [("npm run dev", 754_000.0), ("npx vitest --watch", 212_000.0)].iter().enumerate()
                    .map(|(index, (command, ago))| json!({ "id": format!("sh_{index}"), "command": command, "started": NOW - ago })).collect();
                let subagents = vec![
                    json!({ "session": "ses_sub0", "title": "Check the sign-up copy", "since": NOW - 90_000.0, "asking": false }),
                    json!({ "session": "ses_sub1", "title": "Measure the narrow layout", "since": NOW - 45_000.0, "asking": false }),
                ];
                stand_in.set_background("ses_signup", json!({ "commands": commands, "subagents": subagents, "activity": { "working": 2, "asking": 1, "sessions": rows } }), &[]);
                for (index, (provider, model)) in [("codex-cli", "gpt-6"), ("claude-code", "opus")].iter().enumerate() {
                    stand_in.set_model_state(&format!("ses_sub{index}"), json!({ "model": { "providerID": provider, "id": model }, "runs": true }));
                }
                for (id, provider, model) in [("ses_w0", "claude-code", "opus"), ("ses_w1", "codex-cli", "gpt-6"), ("ses_w2", "claude-code", "sonnet")] {
                    stand_in.set_model_state(id, json!({ "model": { "providerID": provider, "id": model }, "runs": true }));
                }
                stand_in.set_subagents_done("ses_signup", vec![
                    json!({ "session": "ses_sub8", "title": "Read the form's tests", "started": NOW - 480_000., "ended": NOW - 120_000., "state": "finished", "model": "claude-opus" }),
                    json!({ "session": "ses_sub9", "title": "List the error messages", "started": NOW - 600_000., "ended": NOW - 240_000., "state": "finished", "model": "gpt-6" }),
                ]);
                stand_in.add_side_chat("ses_signup", "ses_side_q1", "Why does the taken-email check run twice?", false, Vec::new(), NOW - 590_000.0);
                stand_in.add_side_chat("ses_signup", "ses_side_q2", "Is the rate limit per address or per IP?", false, Vec::new(), NOW - 110_000.0);
                if screen.slug == "activity1130-busy-5380" {
                    for (ix, accent) in [[180u8, 90, 220], [230, 120, 40], [40, 170, 170]].into_iter().enumerate() {
                        let name = format!("signup-step-{ix}.png");
                        stand_in.add_output("ses_signup", json!({ "id": format!("art_b0{ix}"), "path": format!("/Users/sam/Projects/website/notes/{name}"), "name": name, "kind": "image", "type": "image/png", "latest": { "n": 1 } }), &still(ix % 2 == 1, accent));
                    }
                    stand_in.set_output_computers("ses_signup", json!([
                        { "id": "key_here", "name": "MacBook Pro", "here": true, "state": "here" },
                        { "id": "key_mini", "name": "mini-local", "state": "older", "message": "mini-local needs a newer version of Kuvo to show its outputs here. It updates by itself, then shows them." },
                        { "id": "key_lokum", "name": "lokum-tailscale", "state": "failed", "message": "lokum-tailscale’s outputs couldn’t be read. Try again in a moment." },
                    ]));
                    let at = |hours: f64| NOW / 1000. + hours * 3600.;
                    let wakes = [("Daily branch cleanup (03:00)", 7., "1d"), ("Daily branch cleanup (15:00)", 19., "1d"), ("Weekly upstream check (integrations, build tools, OpenUsage price list)", 96., "7d")]
                        .iter().enumerate().map(|(ix, (summary, hours, every))| json!({ "id": format!("wk_{ix}"), "due": at(*hours), "every": every, "summary": summary, "cancelKey": format!("wk_{ix}") })).collect();
                    let watches = ["Watch for stuck sessions (no activity for 90+ min)", "Watch the Mini's memory pressure", "Watch for stalled test processes", "Watch the relay's queue", "Watch lokum's disk", "Watch the nightly build", "Watch the update feed", "Watch the Work Queue's Immediate items"]
                        .iter().enumerate().map(|(ix, summary)| json!({ "letters": format!("w{ix}"), "next": at(0.05 * (ix as f64 + 1.)), "every": "15m", "summary": summary })).collect();
                    stand_in.set_session_wakes("ses_signup", wakes, watches);
                }
                match screen.slug {
                    "activity1127-all" | "activity1127-customize" | "activity1130-busy" | "activity1130-busy-panel" | "activity1130-busy-5380" => stand_in.set_activity_card(&[("side-chats", true)]),
                    "activity1127-few" => stand_in.set_activity_card(&[("outputs", false), ("subagents", false), ("wake-ups", false)]),
                    _ => {}
                }
                stand_in.set_queue("ses_signup", vec![]);
            },
            "outputs-popover-media" | "outputs-popover-images" => {
                use serde_json::json;
                let mini_screen = |dark: bool, accent: [u8; 3], bars: bool| -> Vec<u8> {
                    let (w, h) = (240u32, 152u32);
                    let bg = if dark { [18u8, 19, 22] } else { [243u8, 243, 245] };
                    let side = if dark { [24u8, 25, 29] } else { [248u8, 248, 250] };
                    let card = if dark { [34u8, 36, 42] } else { [255u8, 255, 255] };
                    let line = if dark { [58u8, 62, 70] } else { [222u8, 224, 228] };
                    let img = image::RgbImage::from_fn(w, h, |x, y| {
                        let px = if x < 54 {
                            if x == 53 { line } else if y > 22 && y < 32 && x > 10 && x < 42 { accent } else if (y == 46 || y == 60 || y == 74) && x > 10 && x < 40 { line } else { side }
                        } else if y < 18 {
                            if y == 17 { line } else { side }
                        } else if x > 66 && x < 228 && y > 28 && y < 86 {
                            if x == 67 || x == 227 || y == 29 || y == 85 { line }
                            else if bars && y > 46 && y < 74 && ((x > 80 && x < 98) || (x > 108 && x < 126 && y > 54) || (x > 136 && x < 154 && y > 40) || (x > 164 && x < 182 && y > 58)) { accent }
                            else if !bars && y > 40 && y < 48 && x > 80 && x < 154 { accent }
                            else if !bars && (y == 58 || y == 68) && x > 80 && x < 208 { line }
                            else { card }
                        } else if x > 66 && x < 228 && y > 96 && y < 140 {
                            if x == 67 || x == 227 || y == 97 || y == 139 { line }
                            else if (y == 112 || y == 124) && x > 80 && x < 190 { line }
                            else { card }
                        } else {
                            bg
                        };
                        image::Rgb(px)
                    });
                    let mut out = std::io::Cursor::new(Vec::new());
                    img.write_to(&mut out, image::ImageFormat::Png).expect("mini png");
                    out.into_inner()
                };

                let commands: Vec<_> = [
                    ("npm run dev", 754_000.0),
                    ("npx vitest --watch", 212_000.0),
                    ("tail -f logs/signup.log", 61_000.0),
                ]
                .iter()
                .enumerate()
                .map(|(index, (command, ago))| json!({ "id": format!("sh_{index}"), "command": command, "started": NOW - ago }))
                .collect();
                let subagents = vec![
                    json!({ "session": "ses_sub0", "title": "Check the signup forms", "since": NOW - 90_000.0, "asking": false }),
                    json!({ "session": "ses_sub1", "title": "Run the browser tests", "since": NOW - 45_000.0, "asking": true }),
                    json!({ "session": "ses_sub2", "title": "Review the report", "since": NOW - 20_000.0, "asking": false }),
                ];
                stand_in.set_background("ses_signup", json!({ "commands": commands, "subagents": subagents }), &[]);
                for (index, (provider, model)) in [("codex-cli", "gpt-6"), ("codex-cli", "gpt-6"), ("claude-code", "opus")].iter().enumerate() {
                    stand_in.set_model_state(&format!("ses_sub{index}"), json!({
                        "model": { "providerID": provider, "id": model }, "runs": true
                    }));
                }

                let items: Vec<(&str, &str, &str, &str, Vec<u8>)> = vec![
                    ("art_d01", "morning-report-1118.md", "document", "text/markdown", b"# Morning report".to_vec()),
                    ("art_d02", "screens-insights-overview-light.png", "image", "image/png", mini_screen(false, [10, 122, 255], true)),
                    ("art_d03", "PLAN.md", "document", "text/markdown", b"# Plan".to_vec()),
                    ("art_d04", "screens-insights-overview-dark.png", "image", "image/png", mini_screen(true, [79, 156, 245], true)),
                    ("art_d05", "screens-computer-pairing-waiting-light.png", "image", "image/png", mini_screen(false, [46, 158, 91], false)),
                    ("art_d06", "screens-computer-pairing-waiting-dark.png", "image", "image/png", mini_screen(true, [94, 199, 184], false)),
                    ("art_d07", "sysload.csv", "download", "text/csv", b"ts,load\n1,0.42\n".to_vec()),
                    ("art_d08", "feedback-review-ranking.md", "document", "text/markdown", b"# Ranking".to_vec()),
                    ("art_d09", "screens-usage-rings-light.png", "image", "image/png", mini_screen(false, [242, 115, 92], true)),
                    ("art_d10", "screens-usage-rings-dark.png", "image", "image/png", mini_screen(true, [138, 92, 245], true)),
                    ("art_d11", "machine-scenarios-1118.md", "document", "text/markdown", b"# Scenarios".to_vec()),
                    ("art_d12", "screens-bots-sidebar-light.png", "image", "image/png", mini_screen(false, [245, 153, 61], false)),
                    ("art_d13", "brief-template.md", "document", "text/markdown", b"# Brief".to_vec()),
                    ("art_d14", "slots.json", "code", "application/json", b"{\"slots\":4}".to_vec()),
                ];
                for (id, name, kind, mime, bytes) in items {
                    stand_in.add_output("ses_signup", json!({
                        "id": id, "path": format!("/tmp/{name}"), "name": name,
                        "kind": kind, "type": mime, "latest": { "n": 1 }
                    }), &bytes);
                }
                stand_in.set_queue("ses_signup", vec![]);
            },
            _ if screen.slug.starts_with("outputs-popover-bot") => {
                use serde_json::json;
                stand_in.set_bot_work(
                    "bot_mira",
                    vec![
                        json!({
                            "session": "ses_signup", "title": "Fix the sign-up form wiping on a taken email",
                            "folder": "/Users/you/Projects/website", "project": "/Users/you/Projects/website",
                            "startedBy": "bot_mira", "depth": 1, "state": "working",
                            "started": NOW - 18. * 60_000., "tokens": 48_210,
                            "model": { "providerID": "claude-code", "id": "claude-opus-4-6" },
                            "account": { "name": "Claude Code", "title": "Claude" }
                        }),
                        json!({
                            "session": "ses_cms", "title": "Move the blog to the new CMS",
                            "folder": "/Users/you/Projects/website", "project": "/Users/you/Projects/website",
                            "startedBy": "bot_mira", "depth": 1, "state": "asking",
                            "started": NOW - 42. * 60_000., "tokens": 31_400,
                            "asks": "Wants to run a command: npm run migrate",
                            "model": { "providerID": "codex-cli", "id": "gpt-5.4" },
                            "account": { "name": "Codex", "title": "ChatGPT" }
                        }),
                        json!({
                            "session": "ses_gemini", "title": "Audit mobile viewport spacing on onboarding",
                            "folder": "/Users/you/Projects/website", "project": "/Users/you/Projects/website",
                            "startedBy": "bot_mira", "depth": 1, "state": "working",
                            "started": NOW - 9. * 60_000., "tokens": 19_840,
                            "model": { "providerID": "google", "id": "gemini-3-pro" },
                            "account": { "name": "Gemini", "title": "Google" }
                        }),
                        json!({
                            "session": "ses_dark", "title": "Dark mode for the settings page",
                            "folder": "/Users/you/Projects/website", "project": "/Users/you/Projects/website",
                            "startedBy": "bot_mira", "depth": 1, "state": "finished",
                            "started": NOW - 3. * 3_600_000., "tokens": 27_900,
                            "model": { "providerID": "antigravity", "id": "gemini-3.1-pro" },
                            "account": { "name": "Antigravity", "title": "Antigravity" }
                        }),
                        json!({
                            "session": "ses_lighthouse", "title": "Get the Lighthouse score above 90",
                            "folder": "/Users/you/Projects/website", "project": "/Users/you/Projects/website",
                            "startedBy": "bot_mira", "depth": 1, "state": "stopped",
                            "started": NOW - 73. * 3_600_000., "tokens": 15_200,
                            "model": { "providerID": "codex-cli", "id": "gpt-5.4" },
                            "account": { "name": "Codex", "title": "ChatGPT" }
                        }),
                    ],
                );
                stand_in.set_bot_wakes(
                    "bot_mira",
                    vec![
                        json!({
                            "id": "wk_brief", "due": NOW / 1000. + 25. * 60., "every": "1d",
                            "summary": "Send Friday beta readiness brief", "cancelKey": "wk_brief"
                        }),
                    ],
                    vec![
                        json!({
                            "letters": "ci", "next": NOW / 1000. + 180., "every": "5m",
                            "summary": "Check CI on kuvo/beta35 release branch"
                        }),
                        json!({
                            "letters": "inbox", "next": NOW / 1000. + 420., "every": "10m",
                            "summary": "Watch support queue for new P0 reports"
                        }),
                    ],
                );
            },
            "outputs-popover-bot-long" => {
                let names = ["15:00 branch sweep", "16:00 batch test build", "03:00 branch sweep", "Weekly upstream check", "Nightly docs sync", "Friday beta readiness brief"];
                let wakes = names.iter().enumerate().map(|(ix, name)| serde_json::json!({ "id": format!("wk_{ix}"), "due": NOW / 1000. + 3600. * (ix as f64 + 4.), "every": "1d", "summary": name, "cancelKey": format!("wk_{ix}") })).collect();
                let watches = ["ci", "inbox", "deploys", "errors"].iter().enumerate().map(|(ix, letters)| serde_json::json!({ "letters": letters, "next": NOW / 1000. + 180. * (ix as f64 + 1.), "every": "5m", "summary": format!("Watch {letters}") })).collect();
                stand_in.set_bot_wakes("bot_mira", wakes, watches);
            },
            "floating-composer-group-end" => {
                stand_in.live_group_chat();
                let lines = [
                    "I’ve moved the pricing copy to Thursday morning so legal has a full day with it.",
                    "Release notes are drafted. I left a gap for the sign-up fix until it merges, and linked the two issues it closes.",
                    "The taken-email message is in: “That email already has an account. Sign in instead?” with the link going to sign in, the email filled in.",
                    "Good. Staging is on the release branch now. I’ll tag the candidate once the notes are in.",
                    "Notes are in. Two screenshots still show the old header; I’ll take new ones after the candidate is up.",
                    "Ran the full suite against the candidate: 412 pass, 0 fail. The slowest is still the import test at 41 seconds.",
                    "Tagged 2.4.0-rc.1. If nothing turns up by Thursday noon, it ships Friday at ten.",
                    "New screenshots are in the notes. That’s everything from me for 2.4.",
                ];
                let authors = [serde_json::json!({ "bot": "bot_mira" }), serde_json::json!({ "session": "ses_neon" })];
                stand_in.change_group_chat(|detail| {
                    let messages = lines.iter().enumerate().map(|(ix, text)| serde_json::json!({ "sequence": ix + 1, "at": 124 + ix, "timeWords": "10:15", "kind": "speech", "author": authors[ix % 2], "text": text }));
                    detail["page"] = serde_json::json!({ "after": 0, "through": lines.len(), "more": false, "messages": messages.collect::<Vec<_>>() });
                });
            },
            "floating-composer-grown" => {
                stand_in.set_queue("ses_lighthouse", ["Check the form on mobile", "Add a changelog entry"].iter().enumerate().map(|(index, text)| {
                    serde_json::json!({ "id": format!("msg_shot{index}"), "words": text, "delivery": "queue", "on": "engine", "held": false })
                }).collect());
            },
            "composer-queue-two" | "composer-queue-long" | "composer-queue-dragging" => {
                use serde_json::json;
                let messages = if screen.slug != "composer-queue-long" {
                    vec!["Check the form on mobile", "Add a changelog entry"]
                } else {
                    vec![
                        "Compare the new signup flow with the existing mobile and desktop versions, and call out any changes to field validation, focus or keyboard navigation.",
                        "Update the accessibility checklist", "Run the browser tests", "Add a changelog entry",
                        "Make a screenshot of the result", "Send the review summary",
                    ]
                };
                stand_in.set_queue("ses_signup", messages.iter().enumerate().map(|(index, text)| {
                    json!({ "id": format!("msg_shot{index}"), "words": text, "delivery": "queue", "on": "engine", "held": false })
                }).collect());
            },
            _ if screen.slug.starts_with("bars-") && screen.slug != "bars-bot" => {
                let many = screen.slug == "bars-many";
                let command = |id: &str, words: &str, ago: f64| serde_json::json!({ "id": id, "command": words, "started": NOW - ago, "folder": "/Users/sam/Projects/website" });
                let subagent = |id: &str, title: &str, asking: bool| serde_json::json!({ "session": id, "since": NOW - 40_000.0, "title": title, "asking": asking });
                let commands = if many { vec![command("sh_dev", "npm run dev", 754_000.0), command("sh_test", "npx vitest --watch", 212_000.0), command("sh_tail", "tail -f logs/signup.log", 61_000.0)] } else { vec![command("sh_dev", "npm run dev", 95_000.0)] };
                let subagents = if many { vec![subagent("ses_sub", "Check the other forms", false), subagent("ses_sub2", "Find where the email check runs", true), subagent("ses_sub3", "Write a test for a taken email", false)] } else { vec![subagent("ses_sub", "Check the other forms", false)] };
                stand_in.set_background("ses_signup", serde_json::json!({ "commands": commands, "subagents": subagents }), &[("sh_dev", "> website@2.4.0 dev\n> vite\n\n  VITE v6.0.3  ready in 412 ms\n\n  ➜  Local:   http://localhost:5173/\n  ➜  Network: use --host to expose")]);
            },
            _ if screen.slug.starts_with("pictures-") || screen.slug == "ui1127b-pictures-yours" => stage_pictures(&stand_in),
            "stage-viewer-single" => stage_single_picture(&stand_in),
            "show-file-pictures" | "ui1127b-pictures-one-and-three" => stage_show_file_pictures(&stand_in, false),
            "ui1127b-pictures-tall" => stage_show_file_pictures(&stand_in, true),
            "show-file-cards" => stage_show_file_cards(&stand_in),
            "tool-details" => stage_tool_details(&stand_in),
            _ => if let Some(step) = screen.slug.strip_prefix("running-output-") {
                stage_running_output(&stand_in, step == "group");
            },
            "agent-messages" => stage_agent_messages(&stand_in),
            "chat-wide-table" => {
                use serde_json::json;
                let table = "Here's where each screen's pictures are, light and dark:\n\n| Screen | Light | Dark | Width | Height | Kept in | Taken by | When |\n|---|---|---|---|---|---|---|---|\n| Insights | yes | yes | 1280 | 960 | gpui/shots/screens-insights-light.png | the shots binary | this morning |\n| Model picker | yes | yes | 1280 | 820 | gpui/shots/screens-model-picker-light.png | the shots binary | this morning |\n| Library | yes | yes | 1280 | 820 | gpui/shots/screens-library-light.png | the shots binary | yesterday |\n\nThe table scrolls sideways where the chat is narrower.";
                stand_in.add_message("ses_dark", json!({ "type": "user", "id": "msg_table_u", "time": { "created": NOW - 50_000. }, "text": "Where are the pictures?" }));
                stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "msg_table_a", "time": { "created": NOW - 49_000., "completed": NOW - 45_000. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": table }] }));
            },
            "old-cards-lines" => stage_old_cards(&stand_in),
            _ if screen.slug.starts_with("message-lines") => stage_message_lines(&stand_in),
            "panel-terminal-refused" => {
                // (Its computer answers a new terminal with a bare 404: every computer on one version.)
                stand_in.terminals_refused_as(Some((404, serde_json::json!({}))));
            },
            "text-overflow" => stage_text_overflow(&stand_in),
            "work-item-hover" => stage_work_item_hover(&stand_in),
            "ui1127-chip-row" => {
                use serde_json::json;
                // (The reply-items fixture's #954, added and moved by steps that say its title again.)
                stage_reply_items(&stand_in);
                let title = "Remove slash commands from the desktop app and the box";
                stand_in.add_message("ses_dark", json!({ "type": "user", "id": "msg_q_u", "time": { "created": NOW - 50_000. }, "text": "Queue it again and start." }));
                stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "msg_q_a", "time": { "created": NOW - 49_000., "completed": NOW - 45_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "tool", "id": "q_add", "name": "kuvo-browser_queue_add", "queueNumber": 954, "state": { "status": "completed", "input": { "title": title }, "metadata": { "number": 954 } } },
                    { "type": "tool", "id": "q_upd", "name": "kuvo-browser_queue_update", "state": { "status": "completed", "input": { "item": "#954", "status": "in-progress", "title": title } } },
                    { "type": "text", "text": "Queued and started." }
                ] }));
                stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "msg_q_end", "time": { "created": NOW - 44_000. }, "outcome": "succeeded" }));
            },
            "reply-items" | "reply-items-hover" | "reply-items-narrow" => stage_reply_items(&stand_in),
            "reply-items-formatted" => stage_reply_formatted(&stand_in),
            // A message sent whose delivery its box couldn't confirm (#5347).
            "send-unconfirmed-full" => {
                use serde_json::json;
                stand_in.add_message("ses_dark", json!({ "type": "user", "id": "msg_unsure_u", "time": { "created": NOW - 50_000. }, "text": "Tell Mira the release notes are ready for review." }));
                stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "msg_unsure_a", "time": { "created": NOW - 49_000., "completed": NOW - 45_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "tool", "id": "s_unsure", "name": "kuvo-browser_send_message", "title": "Sent a message", "sendResult": { "outcome": "sent", "target": "Mira", "words": "Its delivery couldn't be confirmed.", "unconfirmed": true },
                      "state": { "status": "completed", "input": { "to": "ses_mira", "text": "The 4.8 release notes are ready for your review: RELEASE.md, under What's new." }, "content": [{ "type": "text", "text": "Saved the message to Mira, but its delivery couldn't be confirmed. Don't send it again." }] } },
                ] }));
                stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "msg_unsure_b", "time": { "created": NOW - 44_500., "completed": NOW - 44_200. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "text", "text": "Told Mira the release notes are ready." }
                ] }));
                stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "msg_unsure_end", "time": { "created": NOW - 44_000. }, "outcome": "succeeded" }));
            },
            // A send the agent got wrong (refused, nothing sent), then its retry that went (#5050).
            _ if screen.slug.starts_with("send-refused") => {
                use serde_json::json;
                let raw = "Say what to write (text).\n\nInput schema: {\"type\":\"object\"}";
                stand_in.add_message("ses_dark", json!({ "type": "user", "id": "msg_send_u", "time": { "created": NOW - 50_000. }, "text": "Tell the Rust box to ship 4.8." }));
                stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "msg_send_a", "time": { "created": NOW - 49_000., "completed": NOW - 45_000. }, "agent": "build", "finish": "stop", "content": [
                    { "type": "tool", "id": "s_read", "name": "read", "state": { "status": "completed", "input": { "filePath": "/Users/sam/Projects/website/RELEASE.md" }, "content": [{ "type": "text", "text": "4.8" }] } },
                    { "type": "tool", "id": "s_git", "name": "shell", "state": { "status": "completed", "input": { "command": "git log --oneline -1" }, "content": [{ "type": "text", "text": "a1b2c3d Ship 4.8" }] } },
                    { "type": "tool", "id": "s_bad", "name": "kuvo-browser_send_message", "title": "Sent a message", "sendResult": { "outcome": "refused", "target": "Rust box 4.8", "words": "It had no text." },
                      "state": { "status": "error", "input": { "to": "Rust box 4.8", "message": "Ship 4.8." }, "error": raw } },
                    { "type": "tool", "id": "s_ok", "name": "kuvo-browser_send_message", "title": "Sent a message", "sendResult": { "outcome": "sent", "target": "Rust box 4.8", "words": "Sent." },
                      "state": { "status": "completed", "input": { "to": "Rust box 4.8", "text": "Ship 4.8 once the checks are green." }, "content": [{ "type": "text", "text": "Sent to Rust box 4.8." }] } },
                    { "type": "text", "text": "Told the Rust box to ship 4.8 once the checks are green." }
                ] }));
                stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "msg_send_end", "time": { "created": NOW - 44_000. }, "outcome": "succeeded" }));
            },
            _ if screen.slug.starts_with("mode-once-") => {
                stand_in.set_full_access(screen.slug != "mode-once-holding");
                stand_in.set_running("ses_signup", false);
                stand_in.set_context("ses_signup", serde_json::json!({ "used": 76_000, "window": 200_000, "summarizeAt": 160_000 }));
                stand_in.set_first_mode(match screen.slug {
                    "mode-once-new" | "mode-once-group" => "askFirst",
                    "mode-once-bot" | "mode-once-side" => "acceptEdits",
                    _ => "fullAccess",
                });
            },
            _ if screen.slug.starts_with("composer5269-") => {
                stand_in.set_full_access(true);
                for session in ["ses_signup", "ses_mira"] {
                    stand_in.set_running(session, false);
                    stand_in.set_context(session, serde_json::json!({ "used": 76_000, "window": 200_000, "summarizeAt": 160_000 }));
                }
            },
            _ => match screen.slug {
                "agents-usage-down" | "agents-rings-down" => stand_in.agents_down("The coding agents keep stopping. Kuvo tries again in about 5 minutes.", true),
                _ => {}
            },
            _ => if let Some(scene) = screen.slug.strip_prefix("site-") {
                stand_in.landing(scene.trim_end_matches("-phone"), NOW);
            },
            }
            let agents = stand_in.clone();
            let client = BoxClient::new(stand_in.clone());
            let window = cx.open_window(size(px(screen.width), px(screen.height)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            let any = window.into();
            cx.update_window(any, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    workspace.set_now(NOW, cx);
                    workspace.read_at_once(cx);
                    if let Some(session) = screen.session {
                        workspace.open_read_at_once(session, window, cx);
                    }
                    if let Some(view) = workspace.conversation() {
                        let card = view.read(cx).asks().clone();
                        if let Some(scene) = screen.slug.strip_prefix("project-starts-") {
                            project_starts::draw(&card, scene, cx);
                        }
                        if screen.slug == "asking-failed" {
                            agents.set_down(true);
                        }
                        // (The same asks may have been folded in a screen before.)
                        if (screen.slug.starts_with("asking") || screen.slug.starts_with("question")) && !screen.slug.ends_with("-folded") && screen.slug != "asking-typed" {
                            card.update(cx, |card, cx| card.open(window, cx));
                        }
                        card.update(cx, |card, cx| match screen.slug {
                            "questions-folded" | "asking-folded" | "asking-typed" => card.fold(cx),
                            over if over.starts_with("asking-over-") && over.ends_with("-folded") => card.fold(cx),
                            "asking-taken-back" | "asking-save-taken-back" => {
                                card.look_at(true);
                                card.take(kuvo_box::asks::Asks::default(), cx);
                            }
                            "questions" | "questions-narrow" => {
                                card.pick(0, 0, cx);
                                card.pick(1, 1, cx);
                            }
                            "asking-save-empty" | "asking-save-sign-in" => {}
                            slug if slug.starts_with("asking-save-") => card.save_example(slug.trim_start_matches("asking-save-"), cx),
                            "asking-instead" => card.choose(3, window, cx),
                            "asking-failed" => card.choose(0, window, cx),
                            _ => {}
                        });
                        if screen.slug == "landed-changing" {
                            view.update(cx, |view, cx| view.change_answer("msg_ask_a", window, cx));
                        }
                        // (It asked, then its computer went away.)
                        if matches!(screen.slug, "asking-away" | "asked-page-away") || screen.slug.starts_with("project-starts-away") {
                            agents.peer_box("key_devbox").expect("devbox").set_down(true);
                            agents.setup_away("key_devbox", NOW - 23. * 60_000., false);
                            let nearest = workspace.client().clone();
                            view.update(cx, |view, cx| view.read_again_now(&nearest, cx));
                        }
                        for (step, n) in screen.opens {
                            view.update(cx, |view, cx| view.open_step(step, *n, cx));
                        }
                    }
                    let composer = match workspace.conversation() {
                        Some(view) => view.read(cx).composer().clone(),
                        None => workspace.landing().clone(),
                    };
                    let field = composer.read(cx).field().clone();
                    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
                    composer.update(cx, |composer, cx| composer.attach(screen.attach.iter().map(|path| root.join(path)), cx));
                    if let Some(typed) = screen.typed {
                        field.update(cx, |field, cx| field.set_text(typed, cx));
                    }
                    window.focus(&field.focus_handle(cx), cx);
                    if screen.slug.starts_with("insights-") {
                        workspace.insights_sample(screen.slug, window, cx);
                    }
                    if screen.slug.starts_with("library-") {
                        workspace.library_sample(screen.slug, window, cx);
                    }
                    if screen.slug.starts_with("market-") {
                        workspace.marketplace_sample(screen.slug, window, cx);
                    }
                    if let Some(panel) = screen.panel {
                        panel(workspace, window, cx);
                        if let Some(state) = screen.slug.strip_prefix("project-starts-settings-") {
                            project_starts::permission_state(workspace, state, cx);
                        }
                    }
                });
            })?;
            cx.run_until_parked();
            if screen.slug == "session-menu-delete-changed" {
                stand_in.add_side_chat("ses_dark", "ses_late", "Notes", false, vec![], NOW);
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let Some(kuvo::session_menu::ActivePopover::Delete { view, .. }) = &workspace.read(cx).session_menu().active_popover else {
                        panic!("expected Delete");
                    };
                    let view = view.clone();
                    view.update(cx, |view, cx| view.confirm_delete(window, cx));
                })?;
                cx.run_until_parked();
            }
            if let Some(state) = screen.slug.strip_prefix("proposal-") {
                match state {
                    "bot-failed" | "bot-failed-narrow" => agents.refuse_proposal(409, "studio-mini has no space left, so the bot couldn’t be made.", None),
                    "name-taken" => agents.refuse_proposal(409, "You already have a skill called Release checklist. Give this one another name.", Some("name")),
                    since if since.starts_with("setting-since") => agents.refuse_proposal(409, "This has changed on Lab since. Look at it again, then answer.", None),
                    "not-saved" => agents.refuse_proposal(503, "The main computer couldn’t be reached, so nothing was saved. What you changed is still here.", None),
                    _ => {}
                }
                cx.update_window(any, |root, _, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let view = workspace.read(cx).conversation().expect("the chat").clone();
                    let card = view.read(cx).asks().clone();
                    card.update(cx, |card, cx| {
                        let write = |card: &kuvo::ask_card::AskCard, key: &str, from: &str, to: &str, cx: &mut Context<kuvo::ask_card::AskCard>| {
                            let field = card.proposed_field(key).expect("its field");
                            field.update(cx, |field, cx| field.set_text(field.text().replace(from, to), cx));
                        };
                        match state {
                            "new-edited" => write(card, "description", ", or says one is ready to go out.", ".", cx),
                            "change-whole" => card.edit_proposal(cx),
                            "bot-all" | "skill-from-all" => card.open_proposal(true, None, cx),
                            "setting-since" | "setting-since-narrow" | "bot-failed" | "bot-failed-narrow" | "bot-created" | "bot-first-done" | "bot-first-done-narrow" | "bot-first-stopped" | "bot-team-created" => card.accept_proposal(cx),
                            "bot-not-created" | "service-kept" => card.turn_down_proposal(cx),
                            "skills-from-added" | "service-connected" | "service-open-added" | "service-removed" => card.accept_proposal(cx),
                            "skills-from-one" => card.open_row(Some("release-notes"), cx),
                            "bot-team-out" => card.pick_row("bot_deps", false, cx),
                            "bot-team-one" => card.open_row(Some("bot_review"), cx),
                            "by-hand-changed" => write(card, "instructions", "more than 5%", "more than 2%", cx),
                            "name-taken" | "not-saved" | "added" | "saved" | "job-changed" => card.accept_proposal(cx),
                            "not-added" => card.turn_down_proposal(cx),
                            _ => {}
                        }
                    });
                })?;
                cx.run_until_parked();
                if matches!(state, "added" | "saved" | "job-changed" | "not-added" | "bot-created" | "bot-first-done" | "bot-first-done-narrow" | "bot-first-stopped" | "bot-not-created" | "bot-team-created" | "service-kept" | "skills-from-added" | "service-connected" | "service-open-added" | "service-removed") {
                    cx.update_window(any, |root, window, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                        workspace.open_read_at_once("ses_dark", window, cx);
                        workspace.read_bots_at_once(cx);
                    }))?;
                    cx.run_until_parked();
                }
            }
            // Started again after it was read: what it said before is kept, as last checked.
            if let Some(state) = screen.slug.strip_prefix("queue-paste-") {
                cx.update_window(any, |root, _, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                        let page = queue_page(workspace, cx);
                        let comment = state.starts_with("comment");
                        let composer = if comment { page.read(cx).comment_for_shot().expect("its comment") } else { page.read(cx).item_composer().clone() };
                        composer.update(cx, |composer, cx| {
                            if comment { composer.field().update(cx, |field, cx| field.set_text("This is what it looks like now.", cx)); }
                            if state.ends_with("waits") { composer.adding_for_shot(); } else { composer.paste(kuvo_ui::Pasted::Picture(gpui::Image::from_bytes(gpui::ImageFormat::Bmp, b"no picture".to_vec())), cx); }
                        });
                        page.update(cx, |page, cx| if comment { page.send_comment_for_shot(cx) } else { page.save_sheet(cx) });
                    });
                })?;
                cx.run_until_parked();
            }
            // Rebuild, pressed on the page as read.
            let damaged = screen.slug.strip_prefix("settings-vault-damaged-");
            if let Some(state) = damaged.filter(|state| matches!(*state, "none" | "one" | "several" | "back" | "back-asleep" | "back-several" | "narrow" | "failed")) {
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| vault_rebuild(workspace, state == "failed", window, cx));
                })?;
                cx.run_until_parked();
            }
            if screen.slug == "queue-starting" {
                agents.starting(true);
                cx.update_window(any, |root, _, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| workspace.read_at_once(cx));
                })?;
                cx.run_until_parked();
                // ("Loading…" is quiet its first moment, on the wall's clock: drawn past it.)
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(250));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            // A tab read whole comes on a thread of its own: waited for here; one held back is
            // shown past its quiet moment, at its "Reading…".
            if screen.slug.starts_with("tabs5807-") || screen.slug.starts_with("storage-") {
                if screen.slug.ends_with("-reading") {
                    // ("Reading…" is quiet its first moment, on the wall's clock: drawn past it.)
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                } else {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        let mut read = false;
                        cx.update_window(any, |root, _, cx| {
                            let workspace = root.downcast::<Workspace>().expect("the workspace");
                            read = workspace.read(cx).area_view(workspace.read(cx).area()).and_then(|view| view.read(cx).settings().cloned()).is_some_and(|view| !view.read(cx).page_rows().is_empty());
                        })?;
                        if read || std::time::Instant::now() > deadline {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        cx.run_until_parked();
                    }
                }
                if screen.slug.starts_with("storage-in-use") || screen.slug.starts_with("storage-alone-list") || screen.slug.starts_with("storage-old-sessions") {
                    cx.update_window(any, |root, _, cx| {
                        let workspace = root.downcast::<Workspace>().expect("the workspace");
                        let page = workspace.read(cx).client().settings_page("storage").expect("Storage");
                        let view = workspace.read(cx).area_view(workspace.read(cx).area()).and_then(|view| view.read(cx).settings().cloned()).expect("Settings");
                        view.update(cx, |view, cx| storage_opens(screen.slug, &page, view, cx));
                    })?;
                    cx.run_until_parked();
                }
            }
            // Create Project's sheet browsing devbox's folders (#5855), once its computers are read.
            if screen.slug == "ui1127-create-project-browse" {
                cx.update_window(any, |root, _, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    if let Some(sheet) = workspace.read(cx).create_project().cloned() {
                        sheet.update(cx, |sheet, cx| {
                            sheet.pick_computer(Some("key_devbox".into()), cx);
                            sheet.add(cx);
                        });
                    }
                })?;
                cx.run_until_parked();
            }
            // The Vault page's pictures (#5656): the steps that lead to each, each read in turn.
            if let Some(shot) = screen.slug.strip_prefix("vault6-") {
                for step in 1..10 {
                    let mut more = false;
                    cx.update_window(any, |root, window, cx| {
                        let workspace = root.downcast::<Workspace>().expect("the workspace");
                        workspace.update(cx, |w, cx| more = vault6_then(shot, step, w, window, cx));
                    })?;
                    cx.run_until_parked();
                    if !more {
                        break;
                    }
                }
            }
            let stale = if screen.slug == "storage-away" { Some("offline") } else { screen.slug.strip_prefix("stale994-") };
            if let Some(step) = stale.filter(|step| !matches!(*step, "never" | "computers" | "computer")) {
                // devbox's page was read: now it doesn't answer (or the box says it's away), and
                // the page is read again; or it's slow, or Try Again is pressed.
                let devbox = shell.peer_box("key_devbox").expect("devbox");
                match step {
                    "offline" => {
                        shell.set_away("key_devbox", true);
                        devbox.set_down(true);
                    }
                    "failed" | "refreshing" | "tried" => devbox.set_down(true),
                    _ => {}
                }
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| {
                        if step == "offline" {
                            return workspace.read_at_once(cx);
                        }
                        let view = settings(workspace, "box/key_devbox/permissions", window, cx);
                        view.update(cx, |view, cx| match step {
                            "updating" => view.show_slow(cx),
                            _ => {
                                view.set_place("box/key_devbox/permissions", cx);
                                if step == "refreshing" {
                                    view.show_retrying(cx);
                                } else if step == "tried" {
                                    view.try_again(cx);
                                }
                            }
                        });
                    });
                })?;
                cx.run_until_parked();
            }
            if screen.slug == "queue-active-pill" {
                // The last status chosen once the row is drawn, as a link from elsewhere would (not by clicking its pill).
                cx.update_window(any, |root, _, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    queue_page(workspace.read(cx), cx).update(cx, |page, cx| page.act(QueueAct::PickStatus("canceled".into()), cx));
                })?;
                cx.run_until_parked();
            }
            if screen.slug.starts_with("steps-") {
                // (Over what the chat's own read brought; each press once what's before it is drawn.)
                cx.update_window(any, |root, _, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| turn_steps::stage(screen.slug, NOW, workspace, cx));
                })?;
                let mut pressed = 0;
                loop {
                    cx.run_until_parked();
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                    let more = cx.update_window(any, |root, _, cx| {
                        let workspace = root.downcast::<Workspace>().expect("the workspace");
                        workspace.update(cx, |workspace, cx| turn_steps::press(screen.slug, pressed, workspace, cx))
                    })?;
                    if !more {
                        break;
                    }
                    pressed += 1;
                }
                if screen.slug.starts_with("steps-keyboard") {
                    // (By its key, from the message box: only the keyboard draws its ring.)
                    cx.update_window(any, |root, window, cx| {
                        let workspace = root.downcast::<Workspace>().expect("the workspace");
                        workspace.update(cx, |workspace, cx| turn_steps::write(workspace, window, cx));
                    })?;
                    cx.run_until_parked();
                    // (Back past the changed files, Quote and Copy to the last step.)
                    let keys = ["shift-tab"; 4];
                    for key in keys {
                        let keystroke = gpui::Keystroke::parse(key).unwrap();
                        cx.update_window(any, |_, window, cx| {
                            window.dispatch_keystroke(keystroke.clone(), cx);
                            mouse(window, cx, gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }));
                        })?;
                        cx.run_until_parked();
                    }
                }
            }
            if let Some(step) = screen.slug.strip_prefix("running-output-") {
                // The command prints on, read again into the same view: to 200 lines, then
                // (`done`) to its end.
                let grouped = step == "group";
                let read_again = |cx: &mut HeadlessAppContext| -> anyhow::Result<()> {
                    cx.update_window(any, |root, _, cx| {
                        let workspace = root.downcast::<Workspace>().expect("the workspace");
                        workspace.update(cx, |workspace, cx| {
                            // (The sidebar too: the session's no longer working once it's done.)
                            workspace.read_at_once(cx);
                            workspace.read_open_at_once("ses_dark", cx);
                        });
                    })?;
                    cx.run_until_parked();
                    Ok(())
                };
                if step != "early" {
                    printing.replace_message("ses_dark", running_output_turn(grouped, 200, false));
                    read_again(&mut cx)?;
                }
                if step == "done" {
                    printing.replace_message("ses_dark", running_output_turn(grouped, 200, true));
                    printing.set_running("ses_dark", false);
                    read_again(&mut cx)?;
                }
            }
            if screen.slug.starts_with("asked-page-") && screen.slug.ends_with("-open") || matches!(screen.slug, "asked-page-folded" | "asked-page-gone") {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let card = workspace.read(cx).conversation().expect("the conversation").read(cx).asks().clone();
                    card.update(cx, |card, cx| {
                        card.open_page(window, cx);
                        if screen.slug.ends_with("-folded") { card.fold(cx); }
                    });
                })?;
                cx.run_until_parked();
                let (width, height) = (480, 700);
                let picture = asked_page_picture(width, height);
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&picture).expect("a picture");
                shell.browser_frame(serde_json::json!({ "targetId": "P", "frameId": 1, "width": width, "height": height, "scrollX": 0, "scrollY": 0 }), &jpeg);
                cx.run_until_parked();
            }
            if matches!(screen.slug, "panel-browser-tabs" | "panel-browser-titles") {
                use base64::Engine as _;
                let page = image::load_from_memory(&side_chat_png(false))?.to_rgb8();
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&page)?;
                shell.browser_says("Kuvo.preview", serde_json::json!({
                    "targetId":"P", "url":"http://localhost:3000/signup",
                    "data":base64::engine::general_purpose::STANDARD.encode(jpeg)
                }));
                cx.run_until_parked();
                if screen.slug == "panel-browser-titles" {
                    cx.update_window(any, |_, window, cx| {
                        let position = gpui::point(window.viewport_size().width - px(120.), px(175.));
                        mouse(window, cx, gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position, ..Default::default() }));
                    })?;
                    cx.run_until_parked();
                }
            } else if screen.slug == "panel-browser-new" {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let browser = workspace.read(cx).panel().read(cx).browser().expect("the browser");
                    browser.update(cx, |view, cx| view.new_tab(window, cx));
                })?;
                let created = shell.browser_sent_of("Kuvo.newPanelTab");
                shell.browser_pages(serde_json::json!({"active":"N","pages":[
                    {"targetId":"P","url":"http://localhost:3000/signup"},
                    {"targetId":"N","panelTab":created[0]["tab"],"url":"about:blank"}
                ]}));
                cx.run_until_parked();
            } else if screen.slug.starts_with("panel-browser-wide") {
                if screen.slug.ends_with("-filled") {
                    cx.update_window(any, |root, window, cx| {
                        root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| workspace.toggle_panel_fill(window, cx));
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                }
                // The page as large as its place, at the zoom it has there.
                let asked = shell.browser_sent_of("Kuvo.view").pop().expect("the page is asked for");
                let side = |name: &str| asked[name].as_f64().expect("its size");
                let (width, height, scale) = (side("width"), side("height"), side("scale"));
                let cut = screen.slug.ends_with("-cut");
                let percent = if cut { 100. } else { (width / 10.).floor().clamp(48., 100.) };
                shell.browser_viewport(serde_json::json!({ "targetId": "P", "width": (width * 100. / percent).floor(), "height": (height * 100. / percent).floor(), "scale": scale * percent / 100., "by": "viewer", "percent": percent as u32, "chosen": cut }));
                let (across, down) = ((width * scale) as u32, (height * scale) as u32);
                let jpeg = wide_page(screen.slug, across, down, (width * 100. / percent) as f32);
                shell.browser_frame(serde_json::json!({ "targetId": "P", "frameId": 1, "width": across, "height": down, "scrollX": 0, "scrollY": 0 }), &jpeg);
                cx.run_until_parked();
            } else if screen.slug.starts_with("panel-browser") {
                // A page's picture: a plain page, as wide as the panel shows it.
                let picture = image::RgbImage::from_pixel(960, 1200, image::Rgb([250, 250, 250]));
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80).encode_image(&picture).expect("a picture");
                shell.browser_frame(serde_json::json!({ "targetId": "P", "frameId": 1, "width": 480, "height": 600, "scrollX": 0, "scrollY": 0 }), &jpeg);
                if screen.slug == "panel-browser-passkey" {
                    shell.browser_says("Kuvo.passkeyAsked", serde_json::json!({"targetId":"P","host":"http://localhost"}));
                }
                if screen.slug == "panel-browser-save-password" {
                    shell.browser_says("Kuvo.passwordSaveOffer", serde_json::json!({ "targetId": "P", "id": "s1", "site": "localhost:3000", "username": "sam@example.com", "computer": "devbox" }));
                }
                if screen.slug == "panel-browser-use-password" {
                    shell.browser_says("Kuvo.passwordOffer", serde_json::json!({ "targetId": "P", "id": "o1", "site": "localhost:3000", "items": [
                        { "id": "v_1", "name": "Website (test account)", "username": "sam@example.com", "changed": 1 },
                        { "id": "v_2", "name": "Website (admin)", "username": "admin@example.com", "changed": 1 }
                    ] }));
                }
                cx.run_until_parked();
            }
            if screen.slug == "panel-terminal" {
                shell.pty_print("pty_1", b"\x1b[1;34m~/website\x1b[0m \x1b[2mfix/signup-taken-email\x1b[0m\r\n\xe2\x9d\xaf bun test src/components/SignupForm.test.tsx\r\n\r\n \x1b[32m\xe2\x9c\x93\x1b[0m keeps the email on 409 \x1b[2m9ms\x1b[0m\r\n \x1b[32m\xe2\x9c\x93\x1b[0m focuses the email after the error \x1b[2m6ms\x1b[0m\r\n \x1b[32m\xe2\x9c\x93\x1b[0m submits a new account \x1b[2m14ms\x1b[0m\r\n\r\n \x1b[32m3 pass\x1b[0m \x1b[2m0 fail [42ms]\x1b[0m\r\n\r\n\x1b[1;34m~/website\x1b[0m \x1b[2mfix/signup-taken-email\x1b[0m\r\n\xe2\x9d\xaf ");
                cx.run_until_parked();
            }
            // Its shell exited: what it printed stays, that it ended said under it.
            if screen.slug == "panel-terminal-ended" {
                shell.pty_print("pty_1", b"\x1b[1;34m~/website\x1b[0m \xe2\x9d\xaf exit\r\n");
                shell.pty_exit("pty_1", 0);
                cx.run_until_parked();
            }
            if ["market-look-", "market-page-", "market-add-"].iter().any(|states| screen.slug.starts_with(states)) {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.read(cx).marketplace().clone().update(cx, |view, cx| view.sample_next(screen.slug, window, cx));
                })?;
                cx.run_until_parked();
            }
            if screen.slug == "library-menu" || screen.slug == "library-deleted-menu" {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.read(cx).library().clone().update(cx, |view, cx| view.open_sample_menu(window, cx));
                })?;
                cx.run_until_parked();
            }
            if matches!(screen.slug, "composer-queue-dragging" | "asking-over-dragging-folded") {
                let to = cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let conversation = workspace.read(cx).conversation().expect("the conversation");
                    let (from, to) = conversation.read(cx).queue_drag_points();
                    let button = gpui::MouseButton::Left;
                    mouse(window, cx, gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        button, position: from, click_count: 1, ..Default::default()
                    }));
                    mouse(window, cx, gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: from + gpui::point(px(0.), px(8.)), pressed_button: Some(button), ..Default::default()
                    }));
                    assert!(cx.has_active_drag(), "the pointer missed the queue row");
                    to + gpui::point(px(12.), px(8.))
                })?;
                cx.run_until_parked();
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: to, pressed_button: Some(gpui::MouseButton::Left), ..Default::default()
                    }));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            // Restarting after the rings and limits were read: they're kept, marked as updating.
            if matches!(screen.slug, "agents-rings-restarting" | "agents-usage-restarting") {
                agents.agents_restarting();
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| {
                        workspace.rings().clone().update(cx, |rings, cx| {
                            rings.read_at_once(cx);
                            rings.show_card(0, cx);
                        });
                        // (Another section, then Usage again: it's read again as it opens.)
                        if screen.slug == "agents-usage-restarting" {
                            settings(workspace, "Accounts", window, cx);
                            settings(workspace, "Usage", window, cx);
                        }
                    });
                })?;
                cx.run_until_parked();
            }
            // (After the search's change has come through, which leaves the list.)
            cx.update_window(any, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    for _ in 0..screen.walks {
                        workspace.walk(1, window, cx);
                    }
                });
            })?;
            cx.run_until_parked();
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            if screen.slug.starts_with("bot-memory") || screen.slug.starts_with("bot-job") {
                cx.update_window(any, |root, window, cx| {
                    let page = bots_page(root.downcast::<Workspace>().expect("the workspace").read(cx), cx);
                    if screen.slug.starts_with("bot-job") {
                        bot_job_states(&page, &stand_in, job_state(screen.slug), cx);
                    } else {
                        bot_memory_states(&page, &stand_in, memory_state(screen.slug), screen.width > 800., cx);
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
                if screen.slug == "bot-memory-menu" {
                    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                    cx.update_window(any, |root, window, cx| {
                        let bounds = bots_page(root.downcast::<Workspace>().expect("the workspace").read(cx), cx).read(cx).note_row_bounds("memory/phone-first.md").expect("the row is visible");
                        let position = gpui::point(bounds.center().x + px(360. - 40.), bounds.center().y);
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1 }));
                    })?;
                    cx.run_until_parked();
                }
                // (Loading shapes come late, so that a quick read never shows them.)
                cx.advance_clock(std::time::Duration::from_millis(250));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if screen.slug.starts_with("bot-work") || screen.slug.starts_with("bot-settings") {
                let (_, state) = work_state(screen.slug);
                cx.update_window(any, |root, window, cx| {
                    let page = bots_page(root.downcast::<Workspace>().expect("the workspace").read(cx), cx);
                    bot_work_states(&page, screen.slug, cx);
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(250));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                // (By the real clock: what's still being read says so only once it's slow.)
                if state == "loading" {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                }
                if state == "all-foot" {
                    cx.update_window(any, |root, window, cx| {
                        bots_page(root.downcast::<Workspace>().expect("the workspace").read(cx), cx).read(cx).scroll_to_end();
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                }
                if let Some((row, end, keys)) = work_pressed(state) {
                    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                    cx.update_window(any, |root, window, cx| {
                        let bounds = bots_page(root.downcast::<Workspace>().expect("the workspace").read(cx), cx).read(cx).work_row_bounds(row).expect("the row is visible");
                        // (The page's column sits in the middle of the list; what's at a row's end, at the column's.)
                        let column = (bounds.size.width - px(64.)).min(px(720.));
                        let position = if end { gpui::point(bounds.center().x + column / 2. - px(14.), bounds.center().y) } else { bounds.center() };
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1 }));
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                    for key in keys {
                        cx.update_window(any, |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse(key).expect("a key"), cx))?;
                        cx.run_until_parked();
                    }
                    if state == "cancelling" {
                        cx.update_window(any, |root, _, cx| {
                            bots_page(root.downcast::<Workspace>().expect("the workspace").read(cx), cx).update(cx, |page, cx| page.stop_asked(cx));
                        })?;
                        cx.run_until_parked();
                    }
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                }
            }
            if screen.slug.starts_with("bot-move-sessions-") && screen.slug != "bot-move-sessions-done" {
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| bot_move_sessions_states(workspace, &stand_in, screen.slug, window, cx));
                    window.refresh();
                })?;
                cx.run_until_parked();
            }
            if let Some(state) = screen.slug.strip_prefix("sandbox-page-") {
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| sandbox_page_read(workspace, &stand_in, state, window, cx));
                })?;
                cx.run_until_parked();
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| sandbox_page(workspace, &stand_in, state, window, cx));
                    window.refresh();
                })?;
                cx.run_until_parked();
            }
            if matches!(screen.slug, "standby-panel-waking" | "standby-panel-failed") {
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| standby_panel(workspace, &stand_in, screen.slug, window, cx));
                    window.refresh();
                })?;
                cx.run_until_parked();
                // (Its waiting words come after a moment, on the real clock.)
                std::thread::sleep(std::time::Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if screen.slug.starts_with("asleep-") {
                if screen.slug.starts_with("asleep-move-") {
                    cx.update_window(any, |root, window, cx| {
                        root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| pick(workspace, Area::Bots, "elsewhere:bot_mira", window, cx));
                    })?;
                    cx.run_until_parked();
                    cx.update_window(any, |root, _, cx| {
                        root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| asleep_after(workspace, &stand_in, cx));
                    })?;
                    cx.run_until_parked();
                }
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| asleep_asks(workspace, screen.slug, window, cx));
                    window.refresh();
                })?;
                cx.run_until_parked();
                if screen.slug.ends_with("-again") && screen.slug != "asleep-move-sessions-again" {
                    devbox_knows_more(&stand_in);
                }
                if screen.slug == "asleep-move-sessions-idle" {
                    cx.update_window(any, |root, _, cx| root.downcast::<Workspace>().expect("the workspace").read(cx).moves().clone().update(cx, |view, cx| view.tick_sessions(false, cx)))?;
                }
                if !screen.slug.ends_with("-idle") {
                    cx.update_window(any, |root, window, cx| {
                        root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| asleep_confirms(workspace, screen.slug, window, cx));
                        window.refresh();
                    })?;
                }
                cx.run_until_parked();
                match screen.slug.rsplit('-').next() {
                    Some("failed") => stand_in.fail_wake("key_devbox", "Couldn’t wake devbox."),
                    Some("again") => stand_in.finish_wake("key_devbox"),
                    _ => {}
                }
                cx.run_until_parked();
                if screen.slug.starts_with("asleep-move-") && screen.slug.ends_with("-again") {
                    cx.update_window(any, |root, _, cx| {
                        root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| asleep_no_more(workspace, &stand_in, cx));
                    })?;
                    cx.run_until_parked();
                }
                if screen.slug == "asleep-move-failed" {
                    cx.update_window(any, |root, _, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                        bell_listing(workspace, cx, vec![]);
                        workspace.toggle_notifications(cx);
                    }))?;
                }
                cx.advance_clock(std::time::Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if screen.slug.starts_with("bot-on-devbox-") {
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| bot_on_devbox_states(workspace, &stand_in, screen.slug, cx));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.update_window(any, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| bot_on_devbox_saves(workspace, screen.slug, cx));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.advance_clock(match on_devbox(screen.slug).1 {
                    "slow" => std::time::Duration::from_secs(6),
                    "unwoken" | "unwoken-none" => std::time::Duration::from_secs(121),
                    _ => std::time::Duration::from_millis(250),
                });
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if matches!(screen.slug, "bot-edit-scrolled" | "bot-edit-avatar-hover" | "bot-edit-personality-picker") {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let page = bots_page(workspace.read(cx), cx);
                    if screen.slug == "bot-edit-scrolled" {
                        page.read(cx).scroll_to_end();
                    } else {
                        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, PlatformInput};
                        if screen.slug == "bot-edit-avatar-hover" {
                            let position = page.read(cx).avatar_center().expect("the avatar is visible");
                            mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                        } else {
                            let position = page.read(cx).personality_menu_center().expect("the personality picker is visible");
                            mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        }
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
            }
            if screen.slug == "small-1123-b-1-add-project" {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                // On the Projects heading, where its + shows.
                cx.update_window(any, |_, window, cx| mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent {
                    position: gpui::point(px(150.), px(PROJECTS_Y)), pressed_button: None, modifiers: Modifiers::default(),
                })))?;
                cx.run_until_parked();
            }
            // The folded question under the pointer, and with the keyboard.
            if matches!(screen.slug, "asking-over-hover-folded" | "asking-over-focus-folded") {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let (row, _) = workspace.read(cx).conversation().expect("the conversation").read(cx).queue_drag_points();
                    if screen.slug == "asking-over-hover-folded" {
                        let position = row + gpui::point(px(200.), -kuvo_ui::on_box::ROW);
                        mouse(window, cx, gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position, ..Default::default() }));
                    } else {
                        window.dispatch_keystroke(gpui::Keystroke::parse("f13").unwrap(), cx);
                        window.focus_prev(cx);
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
            }
            // The pointer on a session's arrow, which is there once it's on the row.
            if screen.slug == "subs-arrow" {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                cx.update(|cx| cx.set_global(kuvo::shot_points::ShotPoints::default()));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                let row = cx.update(|cx| cx.global::<kuvo::shot_points::ShotPoints>().0.borrow().get("session-project:ses_webhook").copied()).expect("the row is drawn");
                for x in [15., 16.] {
                    cx.update_window(any, |_, window, cx| {
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: gpui::point(row.left() + px(x), row.center().y), pressed_button: None, modifiers: Modifiers::default() }));
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                }
                cx.advance_clock(std::time::Duration::from_millis(550));
                cx.run_until_parked();
                cx.update(|cx| { cx.remove_global::<kuvo::shot_points::ShotPoints>(); });
            }
            // The pointer resting on a row or mark, where the batch's screens say.
            // The pointer on a mark, where the shots kept where it's drawn (batch 2's tooltips).
            if matches!(screen.slug, "tooltip-bot-mark" | "tooltip-computer-dot" | "projects-menu-read-all" | "projects-header-hover" | "project-menu-read" | "project-menu-elsewhere" | "project-plus-elsewhere" | "market-page-skill-up-hover") {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
                let name = match screen.slug {
                    "tooltip-bot-mark" => "bot-bot_mira-mark",
                    "market-page-skill-up-hover" => "window-up",
                    "tooltip-computer-dot" => "computer-dot-key_studio",
                    "projects-menu-read-all" | "projects-header-hover" => "header-chats",
                    "project-menu-read" => "project-Website",
                    "project-menu-elsewhere" => "project-Billing",
                    _ => "project-Kuvo",
                };
                cx.update(|cx| cx.set_global(kuvo::shot_points::ShotPoints::default()));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                let position = cx.update(|cx| cx.global::<kuvo::shot_points::ShotPoints>().0.borrow().get(name).copied()).expect("the mark is drawn").center();
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                    if matches!(screen.slug, "projects-menu-read-all" | "project-menu-read" | "project-menu-elsewhere") {
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Right, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::default(), click_count: 1 }));
                        // (On the menu, as a hand would go: the button's tooltip doesn't show.)
                        let on_menu = position + gpui::point(px(110.), px(24.));
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: on_menu, pressed_button: None, modifiers: Modifiers::default() }));
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(550));
                cx.run_until_parked();
                cx.update(|cx| { cx.remove_global::<kuvo::shot_points::ShotPoints>(); });
            }
            if screen.slug.starts_with("pins-") {
                pins::then(screen.slug, any, &mut cx)?;
            }
            // Pressed one after another, each once the one before it is drawn.
            for pressed in presses(screen.slug) {
                if let Some(key) = pressed.strip_prefix("key:") {
                    cx.update_window(any, |_, window, cx| {
                        window.dispatch_keystroke(gpui::Keystroke::parse(key).expect("a key"), cx);
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                    continue;
                }
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                cx.update(|cx| cx.set_global(kuvo::shot_points::ShotPoints::default()));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                // ("over:": only pointed at.)
                let (pressed, over) = pressed.strip_prefix("over:").map_or((*pressed, false), |name| (name, true));
                let (pressed, button) = pressed.strip_prefix("right:").map_or((pressed, MouseButton::Left), |name| (name, MouseButton::Right));
                let position = cx.update(|cx| cx.global::<kuvo::shot_points::ShotPoints>().0.borrow().get(pressed).copied()).unwrap_or_else(|| panic!("{pressed} is drawn")).center();
                cx.update_window(any, |_, window, cx| {
                    if over {
                        mouse(window, cx, PlatformInput::MouseMove(gpui::MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                        window.refresh();
                        return;
                    }
                    mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers: Modifiers::default(), click_count: 1 }));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.update(|cx| { cx.remove_global::<kuvo::shot_points::ShotPoints>(); });
            }
            // A right-click on the chat "Recipe ideas" (its row under Chats), then Move to Project….
            if screen.slug == "chat-move-to-project" {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                let position = gpui::point(px(180.), px(674.));
                cx.update_window(any, |root, window, cx| {
                    mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Right, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::default(), click_count: 1 }));
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| {
                        workspace.move_to_project_menu("ses_recipes", &kuvo::session_menu::PopoverAnchor::Row("session-chat:ses_recipes".into()), window, cx);
                    });
                    window.refresh();
                })?;
                cx.run_until_parked();
            }
            if matches!(screen.slug, "bot-delete-row-hover" | "queue-priority-tooltip") {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let position = if screen.slug == "bot-delete-row-hover" {
                        bots_page(workspace.read(cx), cx).read(cx).delete_row_center().expect("Delete Bot is visible")
                    } else {
                        queue_page(workspace.read(cx), cx).read(cx).priority_mark_for_shot("wqi_232").expect("an urgent item")
                    };
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(550));
                cx.run_until_parked();
            }
            // The pointer on GitHub's row on hetzner, in the Vault's Integration Tokens.
            if screen.slug == "settings-vault-integration-tokens-open-hover" {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: gpui::point(px(900.), px(335.)), pressed_button: None, modifiers: Modifiers::default() }));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(550));
                cx.run_until_parked();
            }
            if screen.slug == "bot-wake-badge-hover" {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                // Mira's avatar, the first bot in this fixture.
                cx.update_window(any, |_, window, cx| mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent {
                    position: gpui::point(px(83.), px(118.)), pressed_button: None, modifiers: Modifiers::default(),
                })))?;
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(550));
                cx.run_until_parked();
            }
            // A composer's menu opened with a press on its chip, through the window.
            if let Some(at) = match screen.slug {
                "landing-worktree-menu" => Some(gpui::point(px(835.), px(412.))),
                // Settings › Agents: the model for new sessions, in the one picker (#975).
                "settings-a-models-picker" => Some(gpui::point(px(1056.), px(246.))),
                // A computer's Agents › New Sessions › Agent: its menu (#5209).
                "settings1130-agent-menu" => Some(gpui::point(px(1057.), px(534.))),
                // The Vault's Add… (#5656).
                "vault6-04-add-menu" => Some(gpui::point(px(1128.), px(191.))),
                _ => None,
            } {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() }));
                    mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position: at, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { position: at, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1 }));
                })?;
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            // Read up a little: the way back to the end shows over the composer.
            if screen.slug == "floating-composer-scrolled" {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.read(cx).conversation().expect("the conversation").read(cx).list().scroll_by(px(-360.));
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if screen.slug.starts_with("select-drag-") {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let workspace = workspace.read(cx);
                    let view = workspace.conversation().expect("the conversation").read(cx);
                    let anchor = spot_of(workspace, "Moving", false, cx);
                    let top = view.list().list_state().viewport_bounds().top();
                    // Keep the anchor near the top so the later drag endpoints are drawn too.
                    let scroll = anchor.y - top - px(48.);
                    if scroll > px(0.) {
                        view.list().scroll_by(scroll);
                        window.refresh();
                    }
                })?;
                cx.run_until_parked();
            }
            // A right-click on the selection, a row's session menu, or a drag that's under way, through the window.
            if screen.slug == "select-menu" || screen.slug.starts_with("message-hover-") || screen.slug == "select-finished" || screen.slug.starts_with("select-drag-") || screen.slug == "session-menu-row-menu" || screen.slug == "session-menu-held" {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, PlatformInput};
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    if screen.slug == "session-menu-row-menu" || screen.slug == "session-menu-held" {
                        let at = gpui::point(px(190.), px(338.));
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() }));
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position: at, button: MouseButton::Right, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        assert!(workspace.read(cx).session_menu().row_menus.get("session-project:ses_dark").is_some_and(|h| h.is_open()), "right-click at {at:?} missed ses_dark");
                    } else if screen.slug.starts_with("message-hover-") {
                        // The pointer over a message of yours, or of the agent's: its time, Copy and Quote show.
                        let at = spot_of(workspace.read(cx), if screen.slug == "message-hover-yours" { "Keep what they typed" } else { "success path" }, false, cx);
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() }));
                    } else if screen.slug == "select-finished" {
                        // A drag finished: the button's up, and Ask in side chat · Quote show over the selection's end.
                        use gpui::MouseUpEvent;
                        let from = spot_of(workspace.read(cx), "the reset into the success path", false, cx);
                        let to = spot_of(workspace.read(cx), "sets the error on", true, cx);
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers: Modifiers::default() }));
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position: from, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: to, pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() }));
                        mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { position: to, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1 }));
                    } else if screen.slug == "select-menu" {
                        let at = spot_of(workspace.read(cx), "success path", false, cx);
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() }));
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position: at, button: MouseButton::Right, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    } else {
                        let from = spot_of(workspace.read(cx), "Moving", false, cx);
                        let to = match screen.slug {
                            "select-drag-1" => spot_of(workspace.read(cx), "what was typed", true, cx),
                            "select-drag-2" => spot_of(workspace.read(cx), "say which", true, cx),
                            _ => spot_of(workspace.read(cx), "sets the error", true, cx),
                        };
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers: Modifiers::default() }));
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { position: from, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position: to, pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() }));
                    }
                })?;
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if screen.slug == "queue-loading" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            // Edit under your second message, the pointer on it (its tooltip shown); or the message
            // open in its card, edited.
            // The pointer on your message with only a file, so its actions show.
            if screen.slug == "edit-sent-files" {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                for _ in 0..2 {
                    cx.update_window(any, |root, window, cx| {
                        let workspace = root.downcast::<Workspace>().expect("the workspace");
                        // (Its bubble has no words to find: the pointer goes just over the answer
                        // under it, at the column's right.)
                        let answer = spot_of(workspace.read(cx), "The checkout's dark", false, cx);
                        let position = answer + gpui::point(px(600.), px(-50.));
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                }
            }
            if matches!(screen.slug, "edit-sent-hover" | "edit-sent-editing") {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                // (Drawn first, so where its rows are is known.)
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let view = workspace.read(cx).conversation().expect("the conversation").clone();
                    if screen.slug == "edit-sent-hover" {
                        // Edit is the last of the actions at the end of the row under the bubble,
                        // whose words end its one line 16 in from its edge, 10 above its foot.
                        let end = spot_of(workspace.read(cx), EDIT_ASKED, true, cx);
                        let line = kuvo_ui::TypeSize::Body.line_height();
                        let (right, bottom) = (end.x - px(1.) + kuvo_ui::theme::space::S4, end.y + line / 2. + px(10.));
                        let position = gpui::point(right - px(12.), bottom + kuvo_ui::theme::space::S5 / 2.);
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                    } else {
                        view.update(cx, |view, cx| {
                            view.edit_sent("msg_d3", window, cx);
                            let field = view.edit_sent_field().expect("the editing card");
                            field.update(cx, |field, cx| field.set_text(EDIT_EDITED, cx));
                        });
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
                // (Edit shows only once the pointer is on the row: moved again onto it, drawn now, so
                // its tooltip comes.)
                if screen.slug == "edit-sent-hover" {
                    cx.update_window(any, |_, window, cx| {
                        let position = window.mouse_position() + gpui::point(px(0.5), px(0.));
                        mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                        window.refresh();
                    })?;
                    cx.run_until_parked();
                }
                cx.advance_clock(std::time::Duration::from_millis(550));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            if matches!(screen.slug, "bot-page-there-reading" | "bot-page-there-unanswered" | "bot-page-there-retrying") {
                cx.update_window(any, |root, _, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| bot_page_there_held(screen.slug == "bot-page-there-retrying", workspace, cx));
                })?;
                cx.run_until_parked();
                if screen.slug == "bot-page-there-unanswered" {
                    cx.advance_clock(std::time::Duration::from_secs(15));
                    cx.run_until_parked();
                }
                if screen.slug == "bot-page-there-reading" {
                    // (Its line shows only once a read is slow, by the real clock.)
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    cx.update_window(any, |_, window, _| window.refresh())?;
                    cx.run_until_parked();
                }
            }
            // (The rows' shapes come only once a read is slow.)
            if screen.slug == "market-loading" || screen.slug.starts_with("market-page-") && screen.slug.ends_with("-loading") {
                cx.advance_clock(std::time::Duration::from_millis(250));
            }
            if screen.slug=="settings-vault-topic-unanswered" {
                cx.advance_clock(kuvo::settings::UNANSWERED);
                cx.run_until_parked();
            }
            if matches!(screen.slug,"settings-vault-topic-first"|"settings-vault-topic-slow") {
                std::thread::sleep(std::time::Duration::from_millis(250));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            // Catch the working label at the bright part of its pulse.
            if screen.slug == "group-chat-live" {
                cx.advance_clock(std::time::Duration::from_millis(350));
            }
            // Pointed at, what a turn does also shows the way on without it; pressed, who could lead.
            if screen.slug == "column-group-members" {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                let position = gpui::point(px(575.), px(22.));
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }));
                })?;
                cx.run_until_parked();
            }
            if matches!(screen.slug, "group-chat-working-pointed" | "group-chat-leaders") {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
                let position = gpui::point(px(1050.), px(770.));
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
                    if screen.slug == "group-chat-leaders" {
                        mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }));
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
            }
            // A menu or card that just opened is shown fully in, not on the first frame of its
            // entry motion: its clock is the executor's, moved on by just the motion's length.
            cx.advance_clock(kuvo_ui::motion::MotionDuration::Fast.duration());
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            if screen.slug == "queue-new-picture" {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                cx.update_window(any, |_, window, cx| {
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent {
                        position: gpui::point(px(800.), px(300.)), pressed_button: None, modifiers: Modifiers::default(),
                    }));
                })?;
                cx.run_until_parked();
            }
            use kuvo::queue::{ShotHoverPoint, ShotHoverTarget};
            let hover = match screen.slug {
                "queue-item-hover-card" => Some((ShotHoverTarget::Reference(234), 320)),
                "work-item-hover" => Some((ShotHoverTarget::Reference(840), 320)),
                "reply-items-hover" => Some((ShotHoverTarget::Reference(954), 320)),
                "queue-item-status-tooltip" => Some((ShotHoverTarget::ItemStatus, 520)),
                "queue5261-note-hover" | "queue-note-faces-hover" => Some((ShotHoverTarget::Note(2), 320)),
                _ => None,
            };
            if let Some((target, delay_ms)) = hover {
                use gpui::{Modifiers, MouseMoveEvent, PlatformInput};
                cx.update(|cx| cx.set_global(ShotHoverPoint { target, point: Default::default() }));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                cx.update_window(any, |_, window, cx| {
                    let point = cx.global::<ShotHoverPoint>().point.get().expect("the Work Queue hover target");
                    mouse(window, cx, PlatformInput::MouseMove(MouseMoveEvent {
                        position: point, pressed_button: None, modifiers: Modifiers::default(),
                    }));
                })?;
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(delay_ms));
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                cx.advance_clock(kuvo_ui::motion::MotionDuration::Fast.duration());
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                cx.update(|cx| { cx.remove_global::<ShotHoverPoint>(); });
            }
            if screen.slug == "remove-project-elsewhere-waiting" {
                // (Asked last and drawn before devbox's words come: they'd fill it in.)
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| workspace.ask_remove_project("key_devbox:/home/sam/billing", window, cx));
                    window.refresh();
                })?;
            }
            if screen.slug.starts_with("activity-many") || screen.slug == "activity1130-quiet" {
                // How long one more frame takes with all of it (the quiet one to set it beside).
                let started = std::time::Instant::now();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
                println!("{}: a frame in {:?}", screen.slug, started.elapsed());
            }
            if screen.slug.starts_with("project-starts-focus") {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let card = workspace.read(cx).conversation().unwrap().read(cx).asks().clone();
                    card.update(cx, |card, cx| card.open(window, cx));
                })?;
                cx.run_until_parked();
                // The fold control, then Keep Off.
                for _ in 0..2 {
                    cx.update_window(any, |_, window, cx| {
                        let keystroke = gpui::Keystroke::parse("tab").unwrap();
                        window.dispatch_keystroke(keystroke.clone(), cx);
                        mouse(window, cx, gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }));
                    })?;
                    cx.run_until_parked();
                }
            }
            if screen.slug == "chrome-menu" || screen.slug == "chrome-maximized" {
                cx.update_window(any, |_, window, cx| {
                    if screen.slug == "chrome-menu" {
                        window.dispatch_keystroke(gpui::Keystroke::parse("f10").unwrap(), cx);
                    } else {
                        mouse(window, cx, gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position: gpui::point(px(screen.width) - kuvo_ui::theme::caption::WIDTH * 1.5, px(kuvo::title_bar::HEIGHT / 2.)),
                            pressed_button: None, modifiers: Default::default(),
                        }));
                    }
                })?;
                cx.run_until_parked();
                cx.advance_clock(kuvo_ui::motion::MotionDuration::Fast.duration());
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            // (While its answer is on its way: nothing runs between this and the picture.)
            if screen.slug == "proposal-adding" {
                cx.update_window(any, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    let card = workspace.read(cx).conversation().expect("the chat").read(cx).asks().clone();
                    card.update(cx, |card, cx| card.accept_proposal(cx));
                    window.refresh();
                })?;
            }
            let image = cx.capture_screenshot(any)?;
            if chrome_frame(screen.slug).is_some() {
                cx.update(|cx| { cx.remove_global::<kuvo::chrome::Frame>(); });
            }
            let name = format!("screens-{}-{}.png", screen.slug, theme.unwrap_or(appearance.slug()));
            image.save(out.join(&name))?;
            // (A tab's answer held back for its picture goes now.)
            if screen.slug.starts_with("tabs5807-") {
                shell.hold_settings_tabs(false);
            }
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(any, |_, window, cx| {
                if screen.slug == "composer-queue-dragging" {
                    cx.stop_active_drag(window);
                }
                window.remove_window();
            })?;
            cx.run_until_parked();
        }
        let new = StandIn::drift_since(said);
        said += new.len();
        if !new.is_empty() {
            drifted.push((screen.slug, new));
        }
    }
    // (The screens after these are drawn in Kuvo Light and Dark.)
    cx.update(|cx| Theme::set_picks(kuvo_ui::ThemePicks::default(), cx));
    // (The files #5269's composer shots attached.)
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("kuvo-shots-5269"));
    let _ = std::fs::remove_dir_all(sent_files_dir());
    first_minutes::shots(&mut cx, &only, &out)?;
    sign_in_waits::shots(&mut cx, &only, &out)?;
    sandbox_ends::shots(&mut cx, &only, &out)?;
    heard::shots(&mut cx, &only, &out)?;
    home_shots(&mut cx, &only, &out)?;
    computer_page_shots(&mut cx, &only, &out)?;
    everywhere::shots(&mut cx, &only, &out)?;
    every_account::shots(&mut cx, &only, &out)?;
    every_updates::shots(&mut cx, &only, &out)?;
    every_permission::shots(&mut cx, &only, &out)?;
    every_own::shots(&mut cx, &only, &out)?;
    every_search::shots(&mut cx, &only, &out)?;
    every_start::shots(&mut cx, &only, &out)?;
    dots_shots(&mut cx, &only, &out)?;
    pieces::shots(&mut cx, &only, &out)?;
    group_rows::shots(&mut cx, &only, &out)?;
    readme::shots(&mut cx, &only, &out)?;
    live_line::shots(&mut cx, &only, &out)?;
    trips::shots(&mut cx, &only, &out)?;
    bot_chat::shots(&mut cx, &only, &out)?;
    usage_card::shots(&mut cx, &only, &out)?;
    plan_caps::shots(&mut cx, &only, &out)?;
    context_ring::shots(&mut cx, &only, &out)?;
    joined::shots(&mut cx, &only, &out)?;
    joined_sign_in::shots(&mut cx, &only, &out)?;
    group_faces::shots(&mut cx, &only, &out)?;
    let later = StandIn::drift_since(said);
    if !later.is_empty() {
        drifted.push(("first minutes, home, dots, pieces or group faces", later));
    }
    stopped_on_drift(&drifted)
}

/// The run fails where a screen drew what the real box can't send (the stand-in drifted from the
/// box's route contract): each such screen named, with what it drew.
fn stopped_on_drift(drifted: &[(&str, Vec<String>)]) -> anyhow::Result<()> {
    if drifted.is_empty() {
        return Ok(());
    }
    for (screen, said) in drifted {
        eprintln!("{screen} drew what the box can't send:");
        for each in said {
            eprintln!("  {each}");
        }
    }
    anyhow::bail!("{} drew what the box can't send: the stand-in has drifted from the box", if drifted.len() == 1 { "A screen".to_owned() } else { format!("{} screens", drifted.len()) })
}

/// The quiet dots (`dots1127-*`): the sidebar's foot with a grey dot, a blue dot and none; the Bots list;
/// the sessions list; and the usage circles, in light and dark.
fn dots_shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use serde_json::json;

    // (slug, what's marked, the area open)
    let cases = [
        ("dots1127-foot-new", "new", Area::Queue),
        ("dots1127-foot-needs-you", "needs-you", Area::Queue),
        ("dots1127-foot-none", "none", Area::Bots),
        ("dots1127-bots", "mixed", Area::Bots),
        ("dots1127-sessions", "mixed", Area::Sessions),
        ("dots1127-rings", "none", Area::Queue),
        // New blue, waiting on you amber (#5104): the foot and the Bots list.
        ("small1128-dots-bots", "mixed", Area::Bots),
    ];
    for (slug, marked, open) in cases {
        if !only.is_empty() && !only.iter().any(|wanted| wanted == slug || wanted == "dots1127") {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| {
                Theme::set_appearance(appearance, cx);
                use kuvo::yours::{Change, change};
                change(Change::TextSize(kuvo::yours::TextSize::Default), cx);
                change(Change::SidebarWidth(kuvo::sidebar::WIDTH), cx);
            });
            let stand_in = StandIn::at(Replies::Never, NOW);
            stand_in.set_usage_sample(UsageSample::Cards);
            let bot = |state: &str, working: u32, asking: u32, ago: f64| json!({ "working": working, "asking": asking, "state": state, "since": NOW - ago });
            let (inbox, release) = match marked {
                "needs-you" => (bot("needsYou", 0, 1, 600_000.), bot("idle", 0, 0, 3_600_000.)),
                "new" => (bot("idle", 0, 0, 3_600_000.), bot("done", 0, 0, 300_000.)),
                "mixed" => (bot("needsYou", 0, 1, 600_000.), bot("done", 0, 0, 300_000.)),
                _ => (bot("idle", 0, 0, 3_600_000.), bot("idle", 0, 0, 3_600_000.)),
            };
            stand_in.set_bot_now("bot_mira", if marked == "none" { bot("idle", 0, 0, 3_600_000.) } else { bot("working", 1, 0, 90_000.) });
            stand_in.set_bot_now("bot_inbox", inbox);
            stand_in.set_bot_now("bot_release", release);
            stand_in.set_bot_now("bot_docs", bot("idle", 0, 0, 3_600_000.));
            if marked != "mixed" && marked != "needs-you" {
                for id in ["ses_cms", "ses_limits", "ses_move"] {
                    stand_in.set_facts(id, |facts| {
                        facts.as_object_mut().map(|facts| facts.remove("asked"));
                    });
                }
            }
            if marked == "new" || marked == "mixed" {
                stand_in.set_facts("ses_dark", |facts| facts["unread"] = json!(NOW - 8. * 60_000.));
            }
            let client = BoxClient::new(stand_in.clone());
            let window = cx.open_window(size(px(960.), px(820.)), |window, cx| {
                cx.new(|cx| Workspace::new(client, false, window, cx))
            })?;
            let any = window.into();
            cx.update_window(any, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    workspace.set_now(NOW, cx);
                    workspace.read_at_once(cx);
                    // (The Bots list read once, so the foot knows what's new there.)
                    workspace.show_area(Area::Bots, window, cx);
                    workspace.show_area(open, window, cx);
                    if open == Area::Sessions {
                        workspace.open_read_at_once("ses_signup", window, cx);
                    }
                });
            })?;
            cx.run_until_parked();
            cx.advance_clock(kuvo_ui::motion::MotionDuration::Fast.duration());
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            let image = cx.capture_screenshot(any)?;
            let name = format!("{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}

/// The window over your boxes: a session open on another of them (`elsewhere`), the first Quit's note (`quit-note`), the first-launch usage note at the window's corner (`usage-note`, and with the pointer over it: `usage-note-hover`), and another computer
/// whose Kuvo is older than this app, its update chip's card open (`update-older`). And this
/// Mac's own Kuvo waiting for the release this app carries (`update-own-waiting`), and taking it
/// (`update-own-running`).
fn home_shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    // (And #772's: a computer that can't be used, older or out of reach, as the window shows it.)
    for slug in ["elsewhere", "quit-note", "usage-note", "usage-note-hover", "update-older", "update-own-waiting", "update-own-running", "blocked-held", "blocked-unreached", "computer-pairing-waiting", "computer-pairing-readd", "bots-background-offline", "insights-needs-update", "bots-remote-wake", "settings-mac-machine", "fleet-header-updating", "fleet-header-failed", "fleet-header-done", "fleet-overview", "fleet-overview-failed", "fleet-detail-behind", "fleet-detail-failed", "fleet-phase-1", "fleet-phase-2", "fleet-phase-3", "fleet-phase-4", "fleet-phase-5", "fleet-phase-6", "fleet-phase-7", "fleet-header-spinner",
        "state-downloading", "state-getting-ready", "state-installing", "state-ready", "state-nothing-newer", "state-checking", "state-not-checked", "state-found", "state-check-failed", "state-blocked", "state-older", "state-offline", "state-asleep", "state-long-name", "state-settings-behind", "state-settings-updating", "state-settings-prepared", "state-settings-older", "state-settings-page",
        "state-stopped", "state-starting", "state-couldnt-start", "state-silent", "state-moving", "state-no-answer", "state-settings-stopped", "state-settings-starting", "state-settings-couldnt-start", "restart-to-update", "restart-question", "restart-held", "restart-held-full", "fleet-phase-5-app-older", "fleet-phase-5-app-ready", "went-back", "went-back-panel", "went-back-group", "went-back-queue",
        "app-unheard", "app-behind", "app-looking", "app-preparing", "app-ready", "app-held", "app-failed", "app-back", "app-cannot", "app-own-behind", "app-own-preparing", "app-failed-computer-first", "app-ready-computer-first", "app-settings-preparing", "app-settings-ready", "app-settings-held", "app-settings-failed", "app-settings-back", "app-settings-cannot"] {
        if !only.is_empty() && !only.iter().any(|only| only == slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let stand_in = StandIn::at(Replies::Never, NOW);
            let own = slug.starts_with("update-own-");
            if own {
                stand_in.own_update_waits(if slug == "update-own-running" { "updating" } else { "waiting" }, 2);
            } else if slug == "blocked-held" {
                stand_in.peer_box("key_devbox").expect("devbox").set_older(true);
            } else if slug == "insights-needs-update" {
                stand_in.peer_box("key_devbox").expect("devbox").set_lacks(&["usage.insights"]);
            } else if slug == "settings-mac-machine" {
                stand_in.set_computer_system("key_devbox", Some("macOS 15.1"));
            } else if slug.starts_with("usage-note") {
                // (Its box says the first-launch note is due: #222.)
                stand_in.analytics_unnoted();
            } else if slug.starts_with("update-") {
                stand_in.peer_box("key_devbox").expect("devbox").set_older(true);
            }
            // The setup updating to beta.38 (#848's notifier and Computers' update states).
            if let Some(phase) = slug.strip_prefix("fleet-phase-") {
                // (An app a version behind computers whose release retired a name it still looks for.)
                let (phase, app) = phase.split_once('-').map_or((phase, None), |(phase, app)| (phase, Some(app)));
                // (2026-11-23, option A: each of an update's phases, its card open.)
                stand_in.fleet_release(phase.parse::<usize>().unwrap_or(1) - 1, "0.8.0-beta.65", "0.8.0-beta.64");
                let current = if app.is_none() && matches!(phase,"4"|"5"|"6"|"7") { "0.8.0-beta.65" } else { "0.8.0-beta.64" };
                let updater = kuvo::updates::stand_in::StandIn::installed(current, Some(NOW));
                if app.is_some() {
                    for computer in [Some(stand_in.clone()), stand_in.peer_box("key_devbox"), stand_in.peer_box("key_studio"), stand_in.peer_box("key_old")].into_iter().flatten() {
                        computer.set_lacks(&["bots.state"]);
                    }
                }
                if phase == "3" || app == Some("app-ready") {
                    updater.facts.borrow_mut().ready = Some("0.8.0-beta.65".into());
                }
                cx.update(|cx| {
                    kuvo::updates::Updates::install(std::rc::Rc::new(updater), None, cx);
                    cx.set_global(kuvo::reopen::Restarts { go: std::rc::Rc::new(|_, _| Ok(())) });
                });
            } else if let Some(fleet) = slug.strip_prefix("fleet-") {
                stand_in.fleet_sample(fleet.ends_with("failed"), fleet == "header-done", NOW);
            }
            // The open app a version behind computers that are up to date (or still at it), as its own update goes.
            if let Some(state) = slug.strip_prefix("app-") {
                let (newest, older) = ("0.8.0-beta.106", "0.8.0-beta.105");
                stand_in.fleet_release(if state.ends_with("computer-first") { 0 } else { 5 }, newest, older);
                let updater = if state.starts_with("own-") { kuvo::updates::stand_in::StandIn::new(older, Some(NOW)) } else { kuvo::updates::stand_in::StandIn::installed(older, Some(NOW)) };
                {
                    use kuvo_box::update_menu::AppStep;
                    let mut facts = updater.facts.borrow_mut();
                    match state.trim_start_matches("settings-").trim_start_matches("own-").trim_end_matches("-computer-first") {
                        "unheard" => facts.step = AppStep::Unheard,
                        "looking" => facts.step = AppStep::Looking,
                        "preparing" => (facts.step, facts.busy, facts.can_check) = (AppStep::Preparing, true, false),
                        "ready" => facts.ready = Some(newest.into()),
                        "held" => (facts.ready, facts.held) = (Some(newest.into()), Some("This Mac’s disk is full, so the update couldn’t go in. Free up some space, then choose Restart to Update.".into())),
                        "failed" => facts.notice = Some("There isn’t enough space on this disk for Kuvo’s new version: 412 MB more are needed. It goes on by itself once there is.".into()),
                        "back" => facts.back = Some((newest.into(), format!("Kuvo {newest} didn’t open, so you’re back on beta.105."))),
                        "cannot" => (facts.can, facts.can_check) = (kuvo::updates::Can::Not(kuvo::updates::NOT_THIS_BUILD.into()), false),
                        _ => {}
                    }
                    if state == "settings-cannot" {
                        facts.can = kuvo::updates::Can::Not("Kuvo’s updater is missing from the app. Download Kuvo again to get updates.".into());
                    }
                }
                cx.update(|cx| {
                    kuvo::updates::Updates::install(std::rc::Rc::new(updater), None, cx);
                    cx.set_global(kuvo::reopen::Restarts { go: std::rc::Rc::new(|_, _| Ok(())) });
                    // (What it says once over the page was read and closed.)
                    if state.ends_with("back") {
                        kuvo::yours::change(kuvo::yours::Change::WentBackSeen(newest.into()), cx);
                    }
                });
            }
            // How each computer's update stands, and this Mac's own Kuvo stopped (2026-12-21): one
            // computer, Studio, behind an app that has the newest.
            let state = slug.strip_prefix("state-");
            if let Some(state) = state {
                let (app, theirs) = ("0.8.0-beta.101", "0.8.0-beta.100");
                stand_in.fleet_phase(5);
                let at = |version: &str| serde_json::json!({ "current": version, "target": version, "state": "up-to-date", "canRetry": false, "line": { "words": "Up to date", "brief": "Up to date", "tone": "done", "phase": "done" } });
                stand_in.fleet_update(
                    serde_json::json!({ "target": app, "stage": "finished", "phase": "done", "done": 3, "updating": 0, "behind": 1, "failed": 0, "dismissed": false, "failures": [], "shown": false }),
                    vec![("key_stand_in", at(app)), ("key_devbox", at(app)), ("key_studio", at(theirs)), ("key_old", at(app))],
                );
                stand_in.share_setup_lists();
                let studio = stand_in.peer_box("key_studio").expect("studio");
                let says = |name: &str, value: serde_json::Value| studio.info_says(name, value);
                let looked = |how: &str| {
                    studio.info_says("releaseCheck", serde_json::json!(how));
                    studio.info_says("releaseChecked", serde_json::json!(NOW - 300_000.));
                };
                match state {
                    "downloading" | "getting-ready" | "installing" | "ready" | "found" => {
                        looked("found");
                        says("releaseTarget", serde_json::json!(app));
                        says("releaseStep", serde_json::json!(match state { "downloading" => "getting-ready", "installing" => "switching", step => step }));
                        if state == "downloading" {
                            says("releaseFill", serde_json::json!(0.42));
                        }
                    }
                    "nothing-newer" => looked("nothing-newer"),
                    "long-name" => {
                        looked("nothing-newer");
                        stand_in.row_says("key_studio", serde_json::json!({ "name": "studio-mini-upstairs" }));
                    }
                    "settings-behind" | "settings-updating" | "settings-prepared" | "settings-older" | "settings-page" => settings_update(&stand_in, state),
                    "checking" => looked("checking"),
                    "not-checked" => says("releaseCheck", serde_json::json!("never")),
                    "check-failed" => looked("failed"),
                    "blocked" => {
                        looked("blocked");
                        says("releaseCheckProblem", serde_json::json!("There isn’t room on this computer for the update."));
                    }
                    "offline" => stand_in.peer_box("key_studio").expect("studio-mini").set_down(true),
                    "asleep" => {
                        use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
                        let sandbox = Sandbox::new("Sandbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z")
                            .saying(serde_json::json!({ "standby": { "words": "Standby · wakes automatically" } }), serde_json::json!({ "reach": "away", "title": "Available" }));
                        stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
                    }
                    _ => {}
                }
                let updater = kuvo::updates::stand_in::StandIn::installed(app, Some(NOW));
                cx.update(|cx| kuvo::updates::Updates::install(std::rc::Rc::new(updater), None, cx));
            }
            let mac = stand_in.clone();
            let devbox = stand_in.peer_box("key_devbox").expect("devbox");
            if slug == "bots-background-offline" {
                devbox.add_bot("bot_scout", "Scout", serde_json::json!({ "color": "mint", "shape": "round", "face": "calm" }));
                devbox.set_bot_now("bot_scout", serde_json::json!({ "working": 1, "asking": 0, "state": "working", "since": NOW }));
            }
            if slug == "bots-remote-wake" {
                stand_in.move_bot("bot_mira", "devbox");
                devbox.add_bot("bot_mira", "VPS Manager", serde_json::json!({ "color": "mint", "shape": "round", "face": "calm" }));
                devbox.set_bot_wakes("bot_mira", vec![serde_json::json!({
                    "id": "at-check", "due": NOW / 1000. + 180., "summary": "Check VPS health", "cancelKey": "check",
                })], vec![]);
            }
            use kuvo_box::boxes::Pairing;
            let pairing = match slug {
                "computer-pairing-waiting" => Some(Pairing::Checking("Checking this app with your other computers…".into())),
                "computer-pairing-readd" => Some(Pairing::Readd(kuvo_box::Refusal::from_answer(409, &serde_json::to_vec(&serde_json::json!({
                    "reason": "pairing-readd",
                    "title": "This app needs to be paired again",
                    "message": "The computer that added this app was removed. Pair this app again from one of your computers.",
                    "action": { "label": "Pair Again…", "route": "kuvo/devices/pair" },
                }))?))),
                _ => None,
            };
            // (An installed app on Windows or Linux: a newer version is ready, or one didn't open.)
            let restarts = slug.starts_with("restart-") || slug.starts_with("went-back");
            if restarts {
                let updater = kuvo::updates::stand_in::StandIn::installed("0.8.0-beta.62", Some(NOW));
                if slug.starts_with("went-back") {
                    updater.facts.borrow_mut().back = Some(("0.8.0-beta.63".into(), "Kuvo 0.8.0-beta.63 didn’t open, so you’re back on beta.62.".into()));
                } else {
                    let mut facts = updater.facts.borrow_mut();
                    facts.ready = Some("0.8.0-beta.63".into());
                    facts.held = match slug {
                        "restart-held" => Some("Another copy of Kuvo was still open, so the update couldn’t go in. Quit every open Kuvo, then open it again.".into()),
                        "restart-held-full" => Some("This Mac’s disk is full, so the update couldn’t go in. Free up some space, then choose Restart to Update.".into()),
                        _ => None,
                    };
                }
                cx.update(|cx| {
                    kuvo::updates::Updates::install(std::rc::Rc::new(updater), None, cx);
                    cx.set_global(kuvo::reopen::Restarts { go: std::rc::Rc::new(|_, _| Ok(())) });
                });
            }
            let boxes = kuvo::home::stand_in_boxes(stand_in);
            let first = boxes.nearest().expect("the stand-in is the nearest box");
            let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| cx.new(|cx| kuvo::Home::new(boxes, first, false, window, cx)))?;
            let any = window.into();
            cx.update_window(any, |root, window, cx| {
                let home = root.downcast::<kuvo::Home>().expect("the home");
                home.update(cx, |home, cx| {
                    home.set_now(NOW, cx);
                    home.read_at_once(cx);
                    if let Some(pairing) = pairing.clone() {
                        home.workspace().clone().update(cx, |workspace, cx| {
                            workspace.show_in_computers("this", window, cx);
                            let mut switching = workspace.switching().cloned().expect("stand-in computers were read");
                            switching.pairing = pairing;
                            workspace.set_switching(Some(switching), cx);
                        });
                    }
                    if slug == "bots-background-offline" {
                        let nearest = home.workspace().clone();
                        nearest.update(cx, |workspace, cx| workspace.show_area(Area::Bots, window, cx));
                        assert!(home.switch_to("key_devbox", window, cx));
                        home.workspace().clone().update(cx, |workspace, cx| workspace.show_area(Area::Bots, window, cx));
                        nearest.update(cx, |workspace, cx| workspace.connected(Err(kuvo_box::Error::NotRunning("offline".into())), cx));
                    }
                    if slug == "bots-remote-wake" {
                        home.workspace().clone().update(cx, |workspace, cx| workspace.show_area(Area::Bots, window, cx));
                    }
                    if slug == "settings-mac-machine" {
                        home.workspace().clone().update(cx, |workspace, cx| {
                            workspace.show_setting(&kuvo::settings::box_key("key_devbox", "agents"), window, cx);
                        });
                    }
                    if slug == "insights-needs-update" {
                        assert!(home.switch_to("key_devbox", window, cx));
                        home.workspace().clone().update(cx, |workspace, cx| {
                            workspace.open_insights(
                                Some(kuvo::area::UsageFilter { title: "Claude".into(), provider: "claude".into(), account: None }),
                                window,
                                cx,
                            );
                        });
                    }
                    if restarts {
                        home.workspace().clone().update(cx, |workspace, cx| workspace.open_read_at_once("ses_signup", window, cx));
                    }
                    if slug == "went-back-panel" {
                        home.workspace().clone().update(cx, |workspace, cx| workspace.show_panel(Kind::Files, cx));
                    }
                    if slug == "went-back-group" {
                        home.workspace().clone().update(cx, |workspace, cx| group_chat(workspace, window, cx));
                    }
                    if slug == "went-back-queue" {
                        home.workspace().clone().update(cx, |workspace, cx| workspace.show_area(Area::Queue, window, cx));
                    }
                    if slug == "elsewhere" {
                        assert!(home.switch_to("key_devbox", window, cx));
                        home.workspace().clone().update(cx, |workspace, cx| workspace.open_read_at_once("ses_releases", window, cx));
                    }
                    if slug.starts_with("blocked-") {
                        assert!(home.switch_to("key_devbox", window, cx));
                    }
                    if slug == "blocked-unreached" {
                        devbox.set_down(true);
                        home.workspace().clone().update(cx, |workspace, cx| workspace.reach_again(window, cx));
                    }
                    if slug.starts_with("update-") {
                        if !own {
                            assert!(home.switch_to("key_devbox", window, cx));
                        }
                        home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_update_card(cx));
                    }
                    match slug {
                        "fleet-header-updating" | "fleet-header-failed" => home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_fleet_card(cx)),
                        _ if slug.starts_with("app-settings-") => home.workspace().clone().update(cx, |workspace, cx| workspace.show_setting("yours/updates", window, cx)),
                        _ if slug.starts_with("app-") => home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_fleet_card(cx)),
                        _ if slug.starts_with("fleet-phase-") => home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_fleet_card(cx)),
                        "state-no-answer" => {
                            mac.set_down(true);
                            home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_fleet_card(cx));
                        }
                        _ if let Some(state) = state => {
                            let stands = match state.trim_start_matches("settings-") {
                                "stopped" => Some(Stands::Stopped),
                                "starting" => Some(Stands::Starting),
                                "silent" => Some(Stands::Silent),
                                "moving" => Some(Stands::Moving),
                                "couldnt-start" => Some(Stands::Failed { why: "This Mac’s disk is full.".into(), download: None }),
                                _ => None,
                            };
                            if state == "settings-page" {
                                home.workspace().clone().update(cx, |workspace, cx| workspace.show_computer(Some("key_studio"), window, cx));
                            } else if let ("settings-behind" | "settings-updating" | "settings-prepared" | "settings-older", None) = (state, &stands) {
                                home.workspace().clone().update(cx, |workspace, cx| workspace.show_in_computers("this", window, cx));
                            } else if let Some(stands) = stands {
                                if state.starts_with("settings-") {
                                    home.workspace().clone().update(cx, |workspace, cx| workspace.show_in_computers("this", window, cx));
                                }
                                mac.set_stopped(true);
                                let this_kuvo = kuvo::this_kuvo::ThisKuvo::standing(stands, cx);
                                home.set_this_kuvo(this_kuvo, cx);
                            } else {
                                home.workspace().clone().update(cx, |workspace, cx| {
                                    workspace.new_session(None, window, cx);
                                    workspace.landing().clone().update(cx, |landing, cx| landing.pick_computer(Some("key_studio".into()), cx));
                                });
                            }
                            if !state.starts_with("settings-") {
                                home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_fleet_card(cx));
                            }
                        }
                        "fleet-overview" | "fleet-overview-failed" => home.workspace().clone().update(cx, |workspace, cx| workspace.show_in_computers("this", window, cx)),
                        "fleet-detail-behind" => home.workspace().clone().update(cx, |workspace, cx| workspace.show_computer(Some("key_more_0"), window, cx)),
                        "fleet-detail-failed" => home.workspace().clone().update(cx, |workspace, cx| workspace.show_computer(Some("key_devbox"), window, cx)),
                        _ => {}
                    }
                    if slug == "usage-note-hover" {
                        // (The pointer over it: its time waits; the headless window draws no pointer.)
                        home.set_usage_note_hovered(true, cx);
                    }
                    if slug == "quit-note" {
                        home.quit(window, cx);
                        assert!(home.quit_note_shown(), "the stand-in is in its Mac's menu bar");
                    }
                });
            })?;
            cx.run_until_parked();
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            if slug == "restart-question" {
                // (New Item typed in, and the title bar's button pressed.)
                let _title = cx.update_window(any, |_, window, cx| {
                    let title = cx.new(|cx| kuvo_ui::TextField::new(cx).within("New Item"));
                    title.update(cx, |title, cx| gpui::EntityInputHandler::replace_text_in_range(title, None, "Fix the form", window, cx));
                    kuvo::home::ask_to_restart(cx);
                    title
                })?;
                cx.run_until_parked();
            }
            if restarts || slug == "quit-note" || slug.starts_with("fleet-header-") || slug.starts_with("fleet-phase-") || slug.starts_with("app-") || state.is_some() || slug.starts_with("usage-note") {
                // (The notifier's card, its entry motion run to its end.)
                cx.advance_clock(kuvo_ui::motion::MotionDuration::Fast.duration());
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            let image = cx.capture_screenshot(any)?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}

/// Every state of a computer's page in Settings: this Mac's own and another's, how it can be blocked,
/// away, behind or stopped, and what its menu opens.
fn computer_page_shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use kuvo::stand_in::{areas::removal_sheet, permissions::Permissions};
    use kuvo_protocol::settings_pages::{computer::NoAgent, storage::Disk};
    const THIS: &str = "";
    let slugs: [(&str, &str); 29] = [
        ("browser", "key_devbox"), ("well", THIS), ("alone", THIS), ("full", THIS), ("battery", THIS), ("blocked", THIS), ("pressed", THIS), ("signed-out", THIS), ("not-installed", THIS),
        ("stopped", THIS), ("silent", THIS), ("moving", THIS), ("starting", THIS), ("couldnt-start", THIS), ("remove-this", THIS), ("remove-last", THIS),
        ("other", "key_devbox"), ("asking", "key_devbox"), ("nobody", "key_devbox"), ("menu", "key_devbox"), ("rename", "key_devbox"), ("remove", "key_devbox"), ("remove-dirty", "key_devbox"),
        ("away", "key_devbox"), ("away-never-read", "key_studio"), ("asleep", "key_devbox"), ("remove-away", "key_studio"),
        ("older", "key_devbox"), ("couldnt-update", "key_devbox"),
    ];
    for (state, key) in slugs {
        let slug = format!("mach-{state}");
        if !only.is_empty() && !only.contains(&slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let mac = StandIn::at(Replies::Never, NOW);
            let devbox = mac.peer_box("key_devbox").expect("devbox");
            let later = vec!["screenRecording".to_owned(), "accessibility".to_owned(), "fullDiskAccess".to_owned()];
            let blocked = |permissions: &mut Permissions| *permissions = Permissions { later: later.clone(), ..Permissions::nothing_allowed() };
            for each in [&mac, &devbox] {
                each.set_permissions(|permissions| *permissions = Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..Permissions::nothing_allowed() });
            }
            let (current, before) = ("0.8.0", "0.7.4");
            let at = |version: &str| serde_json::json!({ "current": version, "target": version, "state": "up-to-date", "canRetry": false, "line": { "words": "Up to date", "brief": "Up to date", "tone": "done", "phase": "done" } });
            mac.fleet_update(
                serde_json::json!({ "target": current, "stage": "finished", "phase": "done", "done": 4, "updating": 0, "behind": 0, "failed": 0, "dismissed": false, "failures": [], "shown": false }),
                vec![("key_stand_in", at(current)), ("key_devbox", at(current)), ("key_studio", at(current)), ("key_old", at(current))],
            );
            mac.share_setup_lists();
            mac.setup_roles();
            for each in [&mac, &devbox] {
                for (section, page) in kuvo::stand_in::settings::described_pages(kuvo::stand_in::settings::Storage::Usual).into_iter().filter(|(section, _)| section["id"] == "storage") {
                    each.add_settings_section(section, page);
                }
            }
            mac.removes_kuvo(removal_sheet("Stand-in Mac", (state != "remove-last").then_some("devbox"), false, true), removal_sheet("devbox", None, state == "remove-dirty", false));
            match state {
                "alone" | "remove-last" => {
                    mac.computers_alone();
                    mac.set_computer(|computer| computer.alone = true);
                }
                "full" => mac.set_computer(|computer| {
                    computer.disk = Some(Disk { free: 9_000_000_000, total: 494_000_000_000, almost_full: true });
                    computer.done_with = Some(31_000_000_000);
                }),
                "browser" => {
                    mac.set_computer_system("key_devbox", Some("Ubuntu 24.04"));
                    devbox.set_computer(|computer| computer.browser = Some(kuvo_protocol::settings_pages::computer::UnprotectedBrowser::Ubuntu));
                }
                "battery" => mac.set_computer(|computer| computer.battery = true),
                "blocked" => mac.set_permissions(blocked),
                "pressed" => {
                    mac.set_permissions(blocked);
                    mac.set_computer(|computer| computer.opened_panes = vec!["screenRecording".into()]);
                }
                "signed-out" => mac.set_computer(|computer| computer.idle = Some(NoAgent::SignedOut)),
                "not-installed" => mac.set_computer(|computer| computer.idle = Some(NoAgent::NotInstalled)),
                "nobody" => {
                    mac.set_computer_system("key_devbox", Some("macOS 15.1"));
                    devbox.set_permissions(blocked);
                    devbox.set_computer(|computer| computer.nobody_at_screen = true);
                }
                "asking" => devbox.hold_settings_tabs(true),
                "away-never-read" | "remove-away" => {
                    mac.messages_wait(if state == "away-never-read" { 3 } else { 0 });
                    // (As a box offers it for one that's away.)
                    let away = serde_json::json!({
                        "title": "Remove studio-mini?", "line": "Your other computers stop trusting it at once. Its files stay as they are.",
                        "note": "Not while it can’t be reached. Once it’s back, remove Kuvo on it to delete them.", "button": "Remove",
                    });
                    mac.row_says("key_studio", serde_json::json!({ "actions": [{ "id": "rename", "label": "Rename" }, { "id": "connect", "label": "Connect" }, { "id": "remove", "label": "Remove", "removal": { "choices": ["unlink"], "away": away } }] }));
                }
                "older" => {
                    mac.row_says("key_devbox", serde_json::json!({ "compatibility": { "state": "behind", "missing": ["usage.insights"] } }));
                    mac.setup_update(serde_json::json!({ "state": "ready", "version": current, "away": [], "behind": [{ "key": "key_devbox", "name": "devbox" }], "behindReasons": {} }));
                }
                "couldnt-update" => {
                    let why = "There isn’t enough room there for the new version. It needs 1.2 GB.";
                    mac.fleet_update(
                        serde_json::json!({ "target": current, "stage": "failed", "phase": "done", "done": 3, "updating": 0, "behind": 1, "failed": 1, "dismissed": false, "failures": [], "shown": false }),
                        vec![("key_stand_in", at(current)), ("key_devbox", serde_json::json!({ "current": before, "target": current, "state": "failed", "canRetry": true, "reason": why, "rolledBackTo": null, "nextRetryAt": null, "failedAt": (NOW - 600_000.) as u64, "line": { "words": why, "brief": "Couldn’t update", "tone": "warning" } }))],
                    );
                    mac.row_says("key_devbox", serde_json::json!({ "compatibility": { "state": "behind", "missing": ["usage.insights"] } }));
                    mac.setup_update(serde_json::json!({ "state": "ready", "version": current, "away": [], "behind": [{ "key": "key_devbox", "name": "devbox" }], "behindReasons": { "key_devbox": why } }));
                }
                _ => {}
            }
            // (Only a window with its own Kuvo's standing says that it stopped; only one over the
            // stand-in alone reaches the other computers.)
            let stands = match state {
                "stopped" => Some(kuvo::this_kuvo::Stands::Stopped),
                "silent" => Some(kuvo::this_kuvo::Stands::Silent),
                "moving" => Some(kuvo::this_kuvo::Stands::Moving),
                "starting" => Some(kuvo::this_kuvo::Stands::Starting),
                "couldnt-start" => Some(kuvo::this_kuvo::Stands::Failed { why: "This Mac’s disk is full.".into(), download: None }),
                _ => None,
            };
            let homed = stands.is_some();
            let any: gpui::AnyWindowHandle = if homed {
                let boxes = kuvo::home::stand_in_boxes(mac.clone());
                let first = boxes.nearest().expect("the stand-in is the nearest box");
                cx.open_window(size(px(1280.), px(820.)), |window, cx| cx.new(|cx| kuvo::Home::new(boxes, first, false, window, cx)))?.into()
            } else {
                let client = BoxClient::new(mac.clone());
                cx.open_window(size(px(1280.), px(820.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?.into()
            };
            let with = |cx: &mut HeadlessAppContext, does: &mut dyn FnMut(&mut Workspace, &mut Window, &mut Context<Workspace>)| -> anyhow::Result<()> {
                cx.update_window(any, |root, window, cx| {
                    let workspace = if homed { root.downcast::<kuvo::Home>().expect("the home").read(cx).workspace().clone() } else { root.downcast::<Workspace>().expect("the workspace") };
                    workspace.update(cx, |workspace, cx| does(workspace, window, cx));
                })?;
                cx.run_until_parked();
                Ok(())
            };
            with(cx, &mut |workspace, window, cx| {
                workspace.set_now(NOW, cx);
                workspace.read_at_once(cx);
                workspace.show_computer(Some(key), window, cx);
            })?;
            // What happens while its page is open.
            if matches!(state, "away" | "asleep") {
                mac.set_away("key_devbox", true);
                devbox.set_down(true);
                mac.away_asleep(state == "asleep");
                mac.messages_wait(if state == "away" { 1 } else { 0 });
                with(cx, &mut |workspace, _, cx| workspace.read_at_once(cx))?;
            }
            if let Some(stands) = stands {
                mac.set_stopped(true);
                cx.update_window(any, |root, _, cx| root.downcast::<kuvo::Home>().expect("the home").update(cx, |home, cx| {
                    let this_kuvo = kuvo::this_kuvo::ThisKuvo::standing(stands.clone(), cx);
                    home.set_this_kuvo(this_kuvo, cx);
                }))?;
                cx.run_until_parked();
            }
            with(cx, &mut |workspace, _, cx| {
                let Some(page) = computers_page(workspace, cx) else { return };
                page.update(cx, |page, cx| match state {
                    "rename" => page.show_rename(key, cx),
                    "remove-this" => page.show_removal("key_stand_in", false, cx),
                    "remove-last" => page.show_removal("key_stand_in", true, cx),
                    "remove" | "remove-dirty" => page.show_removal(key, false, cx),
                    "remove-away" => page.show_removal(key, true, cx),
                    _ => {}
                });
            })?;
            if state == "menu" {
                use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                cx.update_window(any, |_, window, cx| {
                    let position = point(px(1142.), px(94.));
                    mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }));
                })?;
                cx.run_until_parked();
            }
            for _ in 0..2 {
                cx.advance_clock(std::time::Duration::from_secs(1));
                cx.run_until_parked();
                cx.update_window(any, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            let image = cx.capture_screenshot(any)?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}

/// Settings while computers are behind, as the box says it: two behind with nothing under way
/// (`settings-behind`, and one's page: `settings-page`), one of them preparing the update
/// (`settings-updating`), one that prepared it (`settings-prepared`), and an older box's guess
/// that both are getting ready (`settings-older`).
fn settings_update(stand_in: &StandIn, state: &str) {
    use serde_json::json;
    let (app, theirs) = ("0.8.0-beta.101", "0.8.0-beta.100");
    let named = [("key_studio", "studio-mini"), ("key_old", "old-mini")];
    let older = state == "settings-older";
    let mut reasons = json!({});
    for (at, (key, name)) in named.into_iter().enumerate() {
        let (label, step, phase, why) = match (state, at) {
            ("settings-older", _) => ("Getting ready…", "getting-ready", Some("getting-ready"), "Getting ready…".to_owned()),
            ("settings-updating", 0) => ("beta.100 · Preparing…", "getting-ready", Some("getting-ready"), format!("{name} is preparing the update.")),
            ("settings-prepared", 0) => ("beta.100 · Prepared", "ready", Some("ready"), format!("{name} has prepared the update and is waiting to switch.")),
            (_, 0) => ("beta.100 · Checked 5m ago", "behind", None, format!("{name} checked for updates 5m ago and found nothing newer.")),
            _ => ("beta.100 · Not started", "behind", None, format!("{name} found beta.101 and isn’t downloading it yet.")),
        };
        let mut line = json!({ "words": label, "brief": label, "tone": "working" });
        if let Some(phase) = phase {
            line["phase"] = json!(phase);
        }
        reasons[key] = json!(why);
        let busy = label.ends_with('…') && !older;
        stand_in.row_says(key, json!({
            "reach": "connected", "title": "Connected",
            "status": { "tone": if busy { "busy" } else { "plain" }, "words": match label.split_once(" · ") { _ if older => "Not up to date", Some((version, "Checked 5m ago")) => version, Some((_, step)) => step, None => label } },
            "fleetUpdate": { "current": theirs, "target": app, "state": step, "canRetry": false, "line": line },
        }));
    }
    let list = |of: &[(&str, &str)]| json!(of.iter().map(|(key, name)| json!({ "key": key, "name": name })).collect::<Vec<_>>());
    let mut update = json!({ "version": app, "away": [], "behind": list(&named), "behindReasons": reasons });
    let (says, title, words) = match state {
        "settings-older" => ("updating", "Updating to Kuvo 0.8.0-beta.101…", "2 still to switch."),
        "settings-updating" => ("updating", "Updating to Kuvo 0.8.0-beta.101…", "studio-mini is preparing the update. old-mini still runs beta.100."),
        "settings-prepared" => ("ready", "Kuvo 0.8.0-beta.101 is ready", "studio-mini has prepared the update and is waiting to switch. old-mini still runs beta.100."),
        _ => ("unknown", "Kuvo 0.8.0-beta.101", "studio-mini and old-mini still run beta.100."),
    };
    (update["state"], update["title"], update["words"]) = (json!(says), json!(title), json!(words));
    if !older {
        update["updating"] = list(if state == "settings-updating" { &named[..1] } else { &[] });
    }
    stand_in.setup_update(update);
}

fn usage_page(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { settings(w, "Usage", window, cx); }
fn yours_agents(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { settings(w, "yours/agents", window, cx); }
fn yours_voice(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) { settings(w, "yours/voice", window, cx); }



/// Send Feedback, and with its draft not read (its stand-in is told so before it opens).
fn feedback(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    w.show_feedback(window, cx);
}
fn feedback_unread(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    w.show_feedback(window, cx);
}
