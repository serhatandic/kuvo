//! Renting a sandbox and the work licence (#5112), and sandboxes among your computers (#5368), as
//! someone uses them, against the stand-in's account (nothing real is reached, nothing is paid):
//! Plans with nothing picked, signing in only then, the wait while checkout is open, a declined
//! card, Settings › Account, and a sandbox's page with its plan. Clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::computers::{ComputersView, Shown};
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, Entity<ComputersView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    // (Tall enough for all of Plans: its cards and only the licence under them.)
    cx.simulate_resize(size(px(1280.), px(1400.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Computers).and_then(|view| view.read(cx).computers_page().cloned())).expect("Computers' page");
    (workspace, page, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn sheet(page: &Entity<ComputersView>, cx: &mut VisualTestContext) -> Option<&'static str> {
    page.read_with(cx, |page, cx| page.plans().and_then(|plans| plans.read(cx).sheet()))
}

fn opened(page: &Entity<ComputersView>, cx: &mut VisualTestContext) -> Option<String> {
    page.read_with(cx, |page, cx| page.plans().and_then(|plans| plans.read(cx).opened.clone()))
}

fn three() -> Vec<Sandbox> {
    vec![
        Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z"),
        Sandbox::new("scratch", "starter", "monthly", "starting", "2027-01-03T00:00:00.000Z"),
    ]
}

/// Signed out, with nothing rented: the sidebar's quiet offer opens Plans, the box's recommended
/// plan picked and the bar showing it; another can be picked; Continue asks you to sign in only then, with a code by email (a wrong one says why in
/// the box's words); signed in, checkout opens in the browser and the window waits; once it's paid,
/// you're back among your computers. Nothing is bought until the box says it's paid.
#[gpui::test]
fn renting_a_sandbox_signs_in_only_when_buying_and_waits_for_checkout(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "rail-bots");
    click(cx, "plans-card");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
    assert!(shown(cx, "plans-page") && shown(cx, "plans-pick-starter") && shown(cx, "plans-pick-licence"));
    assert!(!shown(cx, "plans-card"), "the offer isn't said twice beside Plans");
    // The box's recommended plan picked from the start, and the bar with it.
    assert!(shown(cx, "plans-pick-pro-picked") && shown(cx, "plans-continue"));
    click(cx, "plans-pick-starter");
    assert!(shown(cx, "plans-pick-starter-picked") && !shown(cx, "plans-pick-pro-picked"));
    click(cx, "plans-pick-pro");
    assert!(shown(cx, "plans-pick-pro-picked"));
    click(cx, "plans-continue");
    assert_eq!(sheet(&page, cx), Some("sign-in"));
    cx.simulate_input("sam@example.com");
    click(cx, "plans-sign-in-go");
    assert_eq!(stand_in.cloud_now().unwrap().sent, vec!["sam@example.com".to_owned()]);
    cx.simulate_input("WRONG000");
    click(cx, "plans-sign-in-go");
    assert!(shown(cx, "plans-sign-in-problem"));
    assert!(stand_in.cloud_now().unwrap().holds.is_empty(), "nothing held before signing in");
    cx.simulate_input("ABCD1234");
    click(cx, "plans-sign-in-go");
    // Signed in: checkout for Pro, open in the browser, and the window waits for it.
    assert_eq!(stand_in.cloud_now().unwrap().holds, vec!["pro".to_owned()]);
    assert_eq!(opened(&page, cx).as_deref(), Some("https://checkout.example/hold_1"));
    assert_eq!(sheet(&page, cx), Some("paying"));
    assert!(shown(cx, "plans-paying-Finish paying in your browser"));
    // Paid, as the box says: back among your computers.
    stand_in.checkout_becomes("paid");
    page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| plans.check_now(cx)));
    cx.run_until_parked();
    assert_eq!(sheet(&page, cx), None);
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::All);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Computers);
}

/// A declined card says so with one next step; Cancel lets the checkout go, and nothing's bought.
#[gpui::test]
fn a_declined_card_says_so_and_cancel_lets_the_checkout_go(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
    cloud.checkout = "declined";
    stand_in.cloud(cloud);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-pick-licence");
    // (The strip shows the licence, not a sandbox that isn't being bought.)
    assert!(shown(cx, "plans-pick-licence-picked") && shown(cx, "plans-strip-licence") && !shown(cx, "plans-strip-plan"));
    click(cx, "plans-continue");
    assert_eq!(stand_in.cloud_now().unwrap().holds, vec!["licence".to_owned()]);
    page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| plans.check_now(cx)));
    cx.run_until_parked();
    assert!(shown(cx, "plans-paying-Your card was declined"));
    click(cx, "plans-paying-cancel");
    assert_eq!(sheet(&page, cx), None);
    // (A declined checkout isn't let go again: only one still pending is.)
    assert!(stand_in.cloud_now().unwrap().released.is_empty());
    // A pending one is.
    stand_in.checkout_becomes("pending");
    click(cx, "plans-continue");
    click(cx, "plans-paying-cancel");
    assert_eq!(stand_in.cloud_now().unwrap().released, vec!["lic_2".to_owned()]);
}

/// With a work licence bought on its own, Pro or Max says the separate licence then ends, and the
/// licence isn't offered again.
#[gpui::test]
fn a_plan_with_the_licence_says_the_separate_one_ends(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::Own));
    let (workspace, _page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-pick-starter");
    assert!(!shown(cx, "plans-licence-ends"));
    click(cx, "plans-pick-max");
    assert!(shown(cx, "plans-licence-ends"));
    assert!(!shown(cx, "plans-pick-licence"), "a licence held isn't offered again");
}

/// A plan or billing that changes at renewal says so on its card, billing as the box says it
/// (monthly or yearly) next to the plan.
#[gpui::test]
fn a_sandbox_changing_its_plan_or_billing_at_renewal_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(vec![
        Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z").changing(Some("max"), Some("monthly")),
        Sandbox::new("big-builds", "max", "monthly", "ready", "2027-01-14T00:00:00.000Z").changing(None, Some("yearly")),
        Sandbox::new("plain", "starter", "monthly", "ready", "2027-01-03T00:00:00.000Z").changing(Some("pro"), None),
    ], Licence::Included));
    let (workspace, page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    click(cx, "rail-computers");
    let plan = |cx: &mut VisualTestContext, key: &str| {
        click(cx, &format!("computer-key_sb_{key}"));
        page.read_with(cx, |page, _| page.said("sandbox-plan")).map(|(_, words)| words).unwrap_or_default()
    };
    assert!(plan(cx, "ci-runner").starts_with("Changes to Max, billed monthly, at renewal"), "plan and billing");
    assert!(plan(cx, "big-builds").starts_with("Changes to Max, billed yearly, at renewal"), "billing alone");
    assert!(plan(cx, "plain").starts_with("Changes to Pro at renewal"), "plan alone, as before");
}

/// Sandboxes are computers: listed among yours with their plan, one getting ready says so; a
/// sandbox's page has its plan with Change Plan, which changes it through the box, and Cancel
/// Sandbox…, asked first. No quiet offer once one's rented.
#[gpui::test]
fn a_sandbox_is_one_of_your_computers_with_its_plan(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(three(), Licence::Included));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    click(cx, "rail-bots");
    assert!(!shown(cx, "plans-card"), "no offer once a sandbox is rented");
    click(cx, "rail-computers");
    assert!(shown(cx, "computer-key_sb_ci-runner") && shown(cx, "computer-sandbox:sb_scratch"));
    let row = |cx: &mut VisualTestContext, key: &str| page.read_with(cx, |page, _| page.said(&format!("computers-row-{key}")));
    assert_eq!(row(cx, "key_sb_ci-runner").map(|(tag, _)| tag).as_deref(), Some("Pro"));
    assert_eq!(row(cx, "sandbox:sb_scratch").map(|(_, status)| status).as_deref(), Some("GettingReady"));
    click(cx, "computer-key_sb_ci-runner");
    assert_eq!(page.read_with(cx, |page, _| page.said("sandbox-plan")), Some(("Pro · $490 a year".into(), "Renews 28 December 2026 · includes your work licence".into())));
    assert!(!shown(cx, "action-remove"), "a sandbox is cancelled, not removed");
    // Change Plan: Plans for this sandbox, its plan marked, then the box changes it.
    click(cx, "sandbox-change-plan");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(Some("sub_ci-runner".into())));
    assert!(!shown(cx, "plans-pick-licence"));
    click(cx, "plans-pick-max");
    click(cx, "plans-continue");
    assert_eq!(stand_in.cloud_now().unwrap().changed, vec![("sub_ci-runner".to_owned(), "max".to_owned())]);
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_sb_ci-runner".into()));
    // Cancel Sandbox…: asked first, then cancelled at the box.
    click(cx, "action-cancel-sandbox-button");
    assert!(page.read_with(cx, |page, _| page.confirm_words()).is_some_and(|(title, message, _)| title == "Cancel ci-runner?" && message.contains("28 December 2026")));
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.cloud_now().unwrap().cancelled, vec!["sub_ci-runner".to_owned()]);
}

/// Settings › Account: who's signed in, each sandbox with its plan and renewal, the licence and
/// invoices in the browser; a licence bought on its own is cancelled after asking; Sign Out signs
/// the setup out.
#[gpui::test]
fn settings_account_shows_the_account_and_manages_it_through_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::Own));
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-page") && shown(cx, "account-who") && shown(cx, "account-no-sandboxes"));
    click(cx, "account-billing-open");
    click(cx, "account-licence-cancel");
    assert!(shown(cx, "account-asking"));
    click(cx, "account-asking-go");
    assert_eq!(stand_in.cloud_now().unwrap().cancelled, vec!["sub_licence".to_owned()]);
    click(cx, "account-sign-out");
    assert!(!stand_in.cloud_now().unwrap().signed_in);
    assert!(shown(cx, "account-signed-out"));
}

/// Each sign-in sends a key the account service takes (16 to 128 letters, digits, `_` or `-`), a
/// new one each time, so a second sign-in gets a new code rather than the first one's again.
#[gpui::test]
fn each_sign_in_sends_a_fresh_key_the_service_takes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    for _ in 0..2 {
        // (Pro, the box's recommended plan, is picked from the start.)
        assert!(shown(cx, "plans-pick-pro-picked"));
        click(cx, "plans-continue");
        assert_eq!(sheet(&page, cx), Some("sign-in"));
        cx.simulate_input("sam@example.com");
        click(cx, "plans-sign-in-go");
        assert!(!shown(cx, "plans-sign-in-problem"), "the code is sent");
        click(cx, "plans-sign-in-cancel");
        page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| plans.pick(None, cx)));
    }
    let keys = stand_in.cloud_now().unwrap().keys;
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
}

/// A sold-out plan picked: the bar offers Tell Me When It's Back in place of paying; signed out,
/// signing in, then on that plan's waitlist, and nothing is bought.
#[gpui::test]
fn the_waitlist_signs_in_then_joins_and_buys_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_out();
    cloud.sold_out = Some("max");
    cloud.no_launch_prices = true;
    stand_in.cloud(cloud);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    // (No launch price unless the box marks one.)
    assert!(!shown(cx, "plans-launch-price") && !shown(cx, "plans-launch-line"));
    click(cx, "plans-pick-max");
    assert!(shown(cx, "plans-sold-out") && !shown(cx, "plans-continue"));
    click(cx, "plans-waitlist-max");
    assert_eq!(sheet(&page, cx), Some("sign-in"));
    cx.simulate_input("sam@example.com");
    click(cx, "plans-sign-in-go");
    cx.simulate_input("ABCD1234");
    click(cx, "plans-sign-in-go");
    let now = stand_in.cloud_now().unwrap();
    assert_eq!(now.waitlisted, vec!["max".to_owned()]);
    assert!(now.holds.is_empty(), "nothing bought");
    assert_eq!(sheet(&page, cx), None);
}

/// Sales paused, as the box says: every plan and the licence keep their price and nothing can be
/// bought. A plan can still be picked, to hear when it's on sale: the bar's Notify signs you in
/// and joins the waitlist of the plan picked. Only the licence can't be picked, as the box says.
#[gpui::test]
fn while_sales_are_paused_nothing_can_be_bought_and_the_waitlist_still_works(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_out();
    cloud.paused = true;
    stand_in.cloud(cloud);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    // (Nothing to rent: the sidebar doesn't offer it.)
    click(cx, "rail-bots");
    assert!(!shown(cx, "plans-card"));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-not-on-sale"));
    // Launch prices, as the box marks them, beside each price and said once under the plans.
    assert!(shown(cx, "plans-launch-price") && shown(cx, "plans-launch-line"));
    assert!(shown(cx, "plans-opening-soon") && shown(cx, "plans-waitlist"));
    assert!(!shown(cx, "plans-continue") && !shown(cx, "plans-waitlist-starter"), "no way to pay, and one waitlist button");
    click(cx, "plans-pick-licence");
    assert!(!shown(cx, "plans-pick-licence-picked"), "the licence can't be picked while it isn't for sale");
    click(cx, "plans-pick-max");
    assert!(shown(cx, "plans-pick-max-picked") && !shown(cx, "plans-continue"));
    // Picked before the pause (a stale page): still nothing goes to checkout.
    page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| {
        plans.pick(Some(kuvo::plans::page::Choice::Licence), cx);
        plans.go_on(cx);
    }));
    cx.run_until_parked();
    assert_eq!(sheet(&page, cx), None);
    // (The stale pick let go: the recommended plan picked again; then Max, to hear about it.)
    assert!(shown(cx, "plans-pick-pro-picked") && !shown(cx, "plans-pick-licence-picked"));
    click(cx, "plans-pick-max");
    click(cx, "plans-waitlist");
    assert_eq!(sheet(&page, cx), Some("sign-in"));
    cx.simulate_input("sam@example.com");
    click(cx, "plans-sign-in-go");
    cx.simulate_input("ABCD1234");
    click(cx, "plans-sign-in-go");
    let now = stand_in.cloud_now().unwrap();
    assert!(now.signed_in);
    assert_eq!(now.waitlisted, vec!["max".to_owned()]);
    assert!(now.holds.is_empty(), "nothing bought");
    assert_eq!(sheet(&page, cx), None);
    assert!(shown(cx, "plans-waitlisted") && !shown(cx, "plans-waitlist"));
}

/// Each plan's words and the plan picked first are the box's (#5586): its points and note on the
/// cards, its recommended plan marked and picked, the strip showing it. A box from before them
/// still shows every plan, without words, the first one picked, and Notify still works.
#[gpui::test]
fn plans_say_the_boxs_words_and_raise_the_plan_it_recommends(cx: &mut TestAppContext) {
    for older in [false, true] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
        cloud.paused = true;
        cloud.no_words = older;
        stand_in.cloud(cloud);
        let (workspace, _page, cx) = open(cx, stand_in.clone());
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
        cx.run_until_parked();
        assert!(["starter", "pro", "max"].iter().all(|plan| shown(cx, &format!("plans-pick-{plan}")) || shown(cx, &format!("plans-pick-{plan}-picked"))) && shown(cx, "plans-strip"));
        assert_eq!(shown(cx, "plans-recommended"), !older);
        assert_eq!(shown(cx, "plans-points"), !older);
        assert_eq!(shown(cx, "plans-note"), !older);
        let first = if older { "starter" } else { "pro" };
        assert!(shown(cx, &format!("plans-pick-{first}-picked")));
        click(cx, "plans-waitlist");
        assert_eq!(stand_in.cloud_now().unwrap().waitlisted, vec![first.to_owned()]);
        assert!(shown(cx, "plans-waitlisted"));
    }
}

/// At the most sandboxes an account can rent, the page says so and no plan can be picked (none is
/// picked for you); only the licence still can.
#[gpui::test]
fn at_the_sandbox_limit_no_plan_can_be_picked_but_the_licence_can(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let five = ["a", "b", "c", "d", "e"].map(|name| Sandbox::new(name, "starter", "monthly", "ready", "2027-01-03T00:00:00.000Z")).to_vec();
    stand_in.cloud(Cloud::signed_in(five, Licence::None));
    let (workspace, _page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-full") && !shown(cx, "plans-pick-pro-picked") && !shown(cx, "plans-bar"));
    click(cx, "plans-pick-pro");
    assert!(!shown(cx, "plans-pick-pro-picked") && !shown(cx, "plans-continue"));
    click(cx, "plans-pick-licence");
    assert!(shown(cx, "plans-pick-licence-picked") && shown(cx, "plans-continue"));
}

/// A plan picked, then sold out as the box reads again: the bar no longer offers to pay for it,
/// only to tell you when it's back.
#[gpui::test]
fn a_plan_sold_out_after_it_was_picked_offers_its_waitlist_not_payment(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-pick-pro-picked") && shown(cx, "plans-continue"));
    let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
    cloud.sold_out = Some("pro");
    stand_in.cloud(cloud);
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    assert!(shown(cx, "plans-pick-pro-picked") && !shown(cx, "plans-continue"));
    assert!(shown(cx, "plans-waitlist-pro"), "it offers to tell you when it's back instead");
}

/// What the box refuses about the bar's button is said in the bar, beside it, not elsewhere on the
/// page.
#[gpui::test]
fn a_refused_waitlist_is_said_in_the_bar(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
    cloud.sold_out = Some("max");
    cloud.refuse_waitlist = true;
    stand_in.cloud(cloud);
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-pick-max");
    click(cx, "plans-waitlist-max");
    let problem = bounds(cx, "plans-problem").expect("the refusal is said");
    let bar = bounds(cx, "plans-bar").unwrap();
    assert!(bar.contains(&problem.origin), "in the bar: {problem:?} {bar:?}");
    assert!(stand_in.cloud_now().unwrap().waitlisted.is_empty());
}

/// A sandbox's page opened while it's getting ready follows it when it joins under its own key.
#[gpui::test]
fn a_sandbox_page_follows_it_when_it_joins(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(three(), Licence::Included));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "rail-computers");
    click(cx, "computer-sandbox:sb_scratch");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("sandbox:sb_scratch".into()));
    stand_in.sandbox_joins("scratch");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_sb_scratch".into()));
    assert!(shown(cx, "computer-head") && !shown(cx, "computer-missing"));
}

/// Settings › Account reads the account again each time it opens: a sign-in made on another
/// computer shows.
#[gpui::test]
fn settings_account_reads_the_account_again_as_it_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-signed-out"));
    stand_in.signed_in_elsewhere();
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/general", window, cx));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-who"));
}
