//! The bar at the message box over real boxes: two throwaway computers joined as a real setup joins,
//! Codex used on A and signed out on B. In B's window a new session is started and its message
//! waits; Sign In on the bar signs in to B's scripted Codex, and the message goes by itself:
//! `joined-sign-in-<state>-*.png`. Before that the waiting message is stopped and resumed, and a
//! move to A is refused, in B's words, while another account's page is open for it.
//!
//! Drawn only when it's asked for by name (`joined-sign-in`), as it needs `node` and the box built.
//! No provider is contacted.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::composer::Composer;
use kuvo::settings::sign_in::Step;
use kuvo_box::BoxClient;
use kuvo_box::accounts::Side;
use kuvo_box::moves::{Kind, Target};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

use super::joined::harness::{self, TwoComputers};

const SLUG: &str = "joined-sign-in";
const CODEX: &str = "agent-codex-cli";
const WORDS: &str = "Which files changed since Friday?";
const SIGNING_IN: &str = "Finish or cancel the sign-in before moving this conversation.";

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    if !only.iter().any(|wanted| wanted == SLUG) {
        return Ok(());
    }
    cx.allow_parking();
    let two = TwoComputers::start();
    for computer in ["A", "B"] {
        two.agents(computer, "agents.browserSignIn", json!([]));
        two.agents(computer, "agents.signOut", json!([]));
    }
    // A signs in to its own Codex, so it's what's used elsewhere.
    let app = two.app();
    let attempt = app.start_sign_in(Side::Agents, "codex-cli", "chatgpt", None, None)?;
    comes_back(&attempt.url);
    harness::until("A's Codex", Duration::from_secs(30), || app.sign_in_status(Side::Agents, "codex-cli", &attempt.id, None).ok()?.is_complete().then_some(()));

    let client = two.on_b();
    client.set_welcomed(true)?;
    let window: AnyWindowHandle = cx.open_window(size(px(1240.), px(820.)), |window, cx| cx.new(|cx| Workspace::new(client.clone(), true, window, cx)))?.into();
    let workspace = cx.update_window(window, |root, _, _| root.downcast::<Workspace>().expect("the workspace"))?;
    cx.update_window(window, |_, window, cx| workspace.update(cx, |workspace, cx| workspace.new_session(None, window, cx)))?;
    let landing = cx.update(|cx| workspace.read(cx).landing().clone());
    until(cx, window, "the bar under a new session", |cx| said(cx, &landing).is_some_and(|said| said.starts_with("Codex isn’t signed in")))?;
    save(cx, window, out, "1-new")?;

    cx.update(|cx| landing.update(cx, |composer, cx| {
        composer.restore(WORDS, &[], cx);
        composer.send(cx);
    }));
    let chat = |cx: &mut HeadlessAppContext| cx.update(|cx| Some(workspace.read(cx).conversation()?.read(cx).composer().clone()));
    until(cx, window, "its message to wait", |cx| chat(cx).and_then(|composer| said(cx, &composer)).is_some_and(|said| said.starts_with("Sign in to Codex")))?;
    let composer = chat(cx).expect("the conversation");
    let session = cx.update(|cx| workspace.read(cx).opened().map(str::to_owned)).expect("its session");
    until(cx, window, "its one message in the queue", |_| waiting(&client, &session) == Some(1))
        .map_err(|error| anyhow::anyhow!("{error}: {:?}, {:?}", client.queue(&session), turns(&client, &session)))?;
    save(cx, window, out, "2-waits")?;

    // Stopped, it waits for the person, and the bar doesn't say that it starts; resumed, it waits
    // for the sign-in as before.
    // (Held for a sign-in it's paused too; only one that was stopped offers Resume.)
    let stopped = |client: &BoxClient| client.queue(&session).ok().map(|queue| queue.bar.idle.go.is_some());
    let still = |cx: &mut HeadlessAppContext| said(cx, &composer).is_some_and(|said| said.starts_with("Sign in to Codex"));
    client.stop_session(&session, None, &[])?;
    until(cx, window, "Stop to hold it", |cx| stopped(&client) == Some(true) && waiting(&client, &session) == Some(1) && said(cx, &composer).is_some_and(|said| said.starts_with("Codex isn’t signed in")))?;
    save(cx, window, out, "2-stopped")?;
    let conversation = cx.update(|cx| workspace.read(cx).conversation().cloned()).expect("the conversation");
    cx.update(|cx| conversation.update(cx, |conversation, cx| conversation.resume_queue(cx)));
    until(cx, window, "Resume to let it wait again", |cx| stopped(&client) == Some(false) && waiting(&client, &session) == Some(1) && still(cx))?;
    anyhow::ensure!(turns(&client, &session) == (0, 0), "nothing went without a sign-in");

    // Another account's page open for it: it can't be moved, and the app says why as its box does.
    let target = Target::new(Kind::Chat, session.clone());
    let mut place = None;
    until(cx, window, "A to be a place it can go", |_| {
        place = client.move_places(&target).ok().and_then(|places| places.places.into_iter().find(|place| place.ok && place.confirm.is_some()));
        place.is_some()
    })?;
    let place = place.expect("A");
    let another = client.add_agent_account("codex-cli")?;
    let page = client.start_sign_in(Side::Agents, &another, "chatgpt", None, Some(&session))?;
    let refused = client.begin_move(&target, &place.key, None, None).err().ok_or_else(|| anyhow::anyhow!("moved with a sign-in's page open"))?;
    anyhow::ensure!(refused.refusal().is_some_and(|refusal| refusal.message == SIGNING_IN), "{refused:?}");
    let moves = cx.update(|cx| workspace.read(cx).moves().clone());
    cx.update_window(window, |_, window, cx| moves.update(cx, |moves, cx| {
        moves.ask(target.clone(), place, None, window, cx);
        moves.submit(window, cx);
    }))?;
    until(cx, window, "the app to say why it didn't move", |cx| cx.update(|cx| moves.read(cx).notice_count() == 1 && !moves.read(cx).busy(&target)))?;
    cx.update(|cx| workspace.update(cx, |workspace, cx| workspace.toggle_notifications(cx)));
    save(cx, window, out, "2-move-refused")?;
    cx.update(|cx| workspace.update(cx, |workspace, cx| workspace.close_notifications(cx)));
    client.cancel_sign_in(Side::Agents, &another, &page.id)?;
    client.remove_unfinished_agent_account(&another)?;
    until(cx, window, "its message to wait as before", |cx| waiting(&client, &session) == Some(1) && still(cx))
        .map_err(|error| anyhow::anyhow!("{error}: {:?}, {:?}", said(cx, &composer), client.queue(&session)))?;

    let bar = cx.update(|cx| composer.read(cx).sign_in_bar_shown()).expect("the bar");
    cx.update(|cx| bar.update(cx, |bar, cx| bar.sign_in(cx)));
    let back = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let sheet = bar.read(cx).sign_ins().read(cx).sheet_of(CODEX)?.clone();
            match sheet.read(cx).step() {
                Step::Waiting { attempt, .. } => Some(attempt.url.clone()).filter(|url| !url.is_empty()),
                _ => None,
            }
        })
    };
    until(cx, window, "Codex's page", |cx| back(cx).is_some())?;
    save(cx, window, out, "3-browser")?;
    comes_back(&back(cx).expect("its page"));

    until(cx, window, "the bar to go", |cx| said(cx, &composer).is_none())?;
    until(cx, window, "its answer", |_| waiting(&client, &session) == Some(0) && turns(&client, &session) == (1, 1))?;
    save(cx, window, out, "4-went")?;
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    println!("{SLUG}: stopped, resumed and kept from moving, the message went once, after one press of Sign In");
    Ok(())
}

/// How many messages wait in `session`, where its box says.
fn waiting(client: &BoxClient, session: &str) -> Option<usize> {
    client.queue(session).ok()?.items.map(|items| items.len())
}

/// How often the message is in `session`, and how many turns ended well.
fn turns(client: &BoxClient, session: &str) -> (usize, usize) {
    let request = kuvo_box::transport::Request::get(format!("kuvo/agents/api/session/{session}/message?order=asc"));
    let rows: serde_json::Value = client.send(&request).ok().and_then(|answer| serde_json::from_slice(&answer.body).ok()).unwrap_or_default();
    let rows = rows["data"].as_array().cloned().unwrap_or_default();
    let count = |is: &dyn Fn(&serde_json::Value) -> bool| rows.iter().filter(|row| is(row)).count();
    (count(&|row| row["type"] == "user" && row["text"] == WORDS), count(&|row| row["type"] == "idle" && row["outcome"] == "succeeded"))
}

fn said(cx: &mut HeadlessAppContext, composer: &Entity<Composer>) -> Option<String> {
    cx.update(|cx| {
        let bar = composer.read(cx).sign_in_bar_shown()?;
        Some(bar.update(cx, |bar, cx| bar.said(cx)))
    })
}

/// The browser, sent from the sign-in's page back to the address it names.
fn comes_back(url: &str) {
    let address = url.split_once("redirect_uri=").and_then(|(_, rest)| rest.split('&').next()).expect("where it comes back to").replace("%3A", ":").replace("%2F", "/");
    let (host, path) = address.strip_prefix("http://").and_then(|rest| rest.split_once('/')).expect("a page here");
    let mut page = std::net::TcpStream::connect(host).expect("the sign-in listens");
    page.set_read_timeout(Some(Duration::from_secs(30))).expect("a limit");
    write!(page, "GET /{path}?state=fixture-state&code=fixture-code HTTP/1.0\r\nHost: {host}\r\n\r\n").expect("asked");
    let mut answer = String::new();
    page.read_to_string(&mut answer).expect("its answer");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}

fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path, state: &str) -> anyhow::Result<()> {
    for appearance in [Appearance::Dark, Appearance::Light] {
        cx.update(|cx| Theme::set_appearance(appearance, cx));
        cx.run_until_parked();
        cx.update_window(window, |_, window, _| window.refresh())?;
        cx.run_until_parked();
        let image = cx.capture_screenshot(window)?;
        let name = format!("{SLUG}-{state}-{}.png", appearance.slug());
        image.save(out.join(&name))?;
        println!("{name}: {}x{}", image.width(), image.height());
    }
    Ok(())
}

/// Lets the window, the clock and the box's threads go on until `check` holds.
fn until(cx: &mut HeadlessAppContext, window: AnyWindowHandle, what: &str, mut check: impl FnMut(&mut HeadlessAppContext) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        cx.advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))?;
        cx.run_until_parked();
        if check(cx) {
            return Ok(());
        }
        anyhow::ensure!(Instant::now() < deadline, "waited for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
