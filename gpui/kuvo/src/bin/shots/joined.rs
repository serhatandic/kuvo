//! The Vault's integration tokens in whole windows over real boxes: two throwaway computers joined
//! as a real setup joins (`kuvo_box/tests/two_computers/harness.rs`), each with a made-up token for
//! the same integration. A's window and B's, light and dark: `joined-vault-token-<state>-*.png`.
//!
//! Drawn only when it's asked for by name (`joined-vault-token`), as it needs `node` and the box
//! built (`scripts/cargo-box.sh build -p kuvo-box`). Show's check is a stand-in: nothing is asked.

#[path = "../../../../kuvo_box/tests/two_computers/harness.rs"]
pub mod harness;

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, px, size};
use harness::TwoComputers;
use kuvo::confirm_you::{Answer, SeeValues};
use kuvo::settings::form::FormEvent;
use kuvo::settings::{Act, At, SettingsView};
use kuvo::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::settings_pages::Row;
use kuvo_box::transport::Request;
use kuvo_ui::{Appearance, Theme};

const SLUG: &str = "joined-vault-token";

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    if !only.iter().any(|wanted| wanted == SLUG) {
        return Ok(());
    }
    cx.allow_parking();
    cx.update(|cx| cx.set_global(SeeValues::new(|_: &str| Answer::Yes, Instant::now)));
    let two = TwoComputers::start();
    let (on_a, on_b) = ("made-up-token-on-a", "made-up-token-on-b");
    let app = two.integration_tokens(on_a, on_b);
    let (row_a, row_b) = (format!("integration-{app}-{}", two.a.key), format!("integration-{app}-{}", two.b.key));

    // B's own window: B's token shows there, and A's doesn't.
    let (window, view) = vault(cx, two.on_b())?;
    open(cx, &view, &listed(&two.on_b(), &row_b, true));
    show(cx, &view, on_b)?;
    save(cx, window, out, "b-shown")?;
    close(cx, &view);
    open(cx, &view, &listed(&two.on_b(), &row_a, false));
    save(cx, window, out, "b-elsewhere")?;
    gone(cx, window)?;

    // A's: its own hidden, then shown; B's, with nothing to show.
    let (window, view) = vault(cx, two.app())?;
    open(cx, &view, &listed(&two.app(), &row_b, false));
    save(cx, window, out, "a-elsewhere")?;
    close(cx, &view);
    open(cx, &view, &listed(&two.app(), &row_a, true));
    save(cx, window, out, "a-hidden")?;
    show(cx, &view, on_a)?;
    save(cx, window, out, "a-shown")?;
    // Signed out from B with it shown: the sheet goes with its row.
    let signed_out = two.on_b().send(&Request::post(format!("kuvo/marketplace/apps/{app}/sign-out"), serde_json::json!({ "computer": two.a.key })))?;
    anyhow::ensure!(signed_out.is_success(), "B couldn't sign A out: {}", signed_out.status);
    until(cx, "the sheet gone", |cx| cx.update(|cx| view.read(cx).form().is_none()))?;
    save(cx, window, out, "a-signed-out")?;
    gone(cx, window)
}

/// The app's whole window over `client`'s box, its Vault open with both tokens on the page.
fn vault(cx: &mut HeadlessAppContext, client: BoxClient) -> anyhow::Result<(AnyWindowHandle, Entity<SettingsView>)> {
    client.set_welcomed(true)?;
    let window: AnyWindowHandle = cx.open_window(size(px(1280.), px(900.)), |window, cx| cx.new(|cx| Workspace::new(client, true, window, cx)))?.into();
    until(cx, "the window's box", |_| true)?;
    let view = cx.update_window(window, |root, window, cx| {
        let workspace = root.downcast::<Workspace>().expect("the workspace");
        workspace.update(cx, |workspace, cx| super::settings(workspace, "vault", window, cx))
    })?;
    until(cx, "both tokens", |cx| cx.update(|cx| view.read(cx).row_title("row-integration-tokens")).as_deref() == Some("2 integration tokens"))?;
    Ok((window, view))
}

/// The token's row as the box lists it, once it has a value to show there or (`shows` false) none.
fn listed(client: &BoxClient, row: &str, shows: bool) -> Row {
    harness::until("the token's row", Duration::from_secs(60), || {
        let row = client.settings_page("vault").ok()?.row(row)?.clone();
        (row.actions.first()?.form.as_ref()?.fields.first()?.shows.is_some() == shows).then_some(row)
    })
}

fn open(cx: &mut HeadlessAppContext, view: &Entity<SettingsView>, row: &Row) {
    cx.update(|cx| view.update(cx, |view, cx| {
        view.act(Act::Found { place: view.place(), row: Some(format!("row-{}", row.id)) }, cx);
        let form = row.actions[0].form.clone().expect("its sheet");
        view.act(Act::Form { at: At::of("vault", row), action: row.actions[0].id.clone(), form: form.into() }, cx);
    }));
}

fn show(cx: &mut HeadlessAppContext, view: &Entity<SettingsView>, token: &str) -> anyhow::Result<()> {
    cx.update(|cx| view.read(cx).form().expect("its sheet").clone().update(cx, |form, cx| form.show_or_hide("token", cx)));
    until(cx, "its token", |cx| cx.update(|cx| view.read(cx).form().is_some_and(|form| form.read(cx).values(cx)["token"] == token)))
}

fn close(cx: &mut HeadlessAppContext, view: &Entity<SettingsView>) {
    cx.update(|cx| view.read(cx).form().expect("its sheet").clone().update(cx, |_, cx| cx.emit(FormEvent::Cancelled)));
}

fn gone(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}

/// The window as it is now, in light and dark.
fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path, state: &str) -> anyhow::Result<()> {
    for appearance in [Appearance::Dark, Appearance::Light] {
        cx.update(|cx| Theme::set_appearance(appearance, cx));
        cx.run_until_parked();
        cx.advance_clock(kuvo_ui::motion::MotionDuration::Fast.duration());
        cx.update_window(window, |_, window, _| window.refresh())?;
        cx.run_until_parked();
        let image = cx.capture_screenshot(window)?;
        let name = format!("{SLUG}-{state}-{}.png", appearance.slug());
        image.save(out.join(&name))?;
        println!("{name}: {}x{}", image.width(), image.height());
    }
    Ok(())
}

/// Lets the window, the clock and the link's threads go on until `check` holds.
fn until(cx: &mut HeadlessAppContext, what: &str, check: impl Fn(&mut HeadlessAppContext) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        cx.advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        if check(cx) {
            return Ok(());
        }
        anyhow::ensure!(Instant::now() < deadline, "waited for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
