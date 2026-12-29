//! Renting a sandbox and the work licence (#5112), and sandboxes among your computers (#5368), as
//! someone uses them, against the stand-in's account (nothing real is reached, nothing is paid):
//! Plans with nothing picked, signing in only then, the wait while checkout is open, a declined
//! card, Settings › Account, and a sandbox's page with its plan. Clicks go through the window.

use gpui::{Bounds, Entity, Focusable, KeyUpEvent, Keystroke, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::computers::{ComputersEvent, ComputersView, Shown};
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
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned())).expect("Computers' page");
    (workspace, page, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// Settings, where your computers are (pressed again, it leaves them).
fn to_settings(cx: &mut VisualTestContext) {
    if !shown(cx, "settings-add-machine") {
        click(cx, "column-settings");
    }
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

/// Signed out, with nothing rented: the sidebar's quiet offer opens Plans, each size with its own
/// count and buy button; buying two Medium asks you to sign in only then, with a code by email (a wrong
/// one says why in the box's words); signed in, checkout for two opens in the browser and the
/// window waits; once it's paid, you're back among your computers. Nothing is bought until the box
/// says it's paid.
#[gpui::test]
fn renting_a_sandbox_signs_in_only_when_buying_and_waits_for_checkout(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, page, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "promo-card-plans");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
    assert!(shown(cx, "plans-page") && shown(cx, "plans-headline") && shown(cx, "plans-sizes"));
    assert!(["starter", "pro", "max"].iter().all(|plan| shown(cx, &format!("plans-tier-{plan}")) && shown(cx, &format!("plans-buy-{plan}")) && shown(cx, &format!("plans-count-{plan}")) && shown(cx, &format!("plans-specs-{plan}"))));
    assert!(shown(cx, "plans-licence") && shown(cx, "plans-licence-get"));
    assert!(!shown(cx, "promo-card"), "the offer isn't said twice beside Plans");
    assert!(shown(cx, "plans-total-pro-monthly-1"));
    click(cx, "plans-count-pro-more");
    assert_eq!(page.read_with(cx, |page, cx| page.plans().map(|plans| plans.read(cx).count_of("pro"))), Some(2));
    assert!(shown(cx, "plans-total-pro-monthly-2"));
    click(cx, "plans-buy-pro");
    assert_eq!(sheet(&page, cx), Some("sign-in"));
    assert!(shown(cx, "checkout-order"), "what's being bought is said while signing in");
    cx.simulate_input("sam@example.com");
    click(cx, "plans-sign-in-go");
    assert_eq!(stand_in.cloud_now().unwrap().sent, vec!["sam@example.com".to_owned()]);
    cx.simulate_input("WRONG000");
    click(cx, "plans-sign-in-go");
    assert!(shown(cx, "plans-sign-in-problem"));
    assert!(stand_in.cloud_now().unwrap().holds.is_empty(), "nothing held before signing in");
    cx.simulate_input("ABCD1234");
    click(cx, "plans-sign-in-go");
    // Signed in: checkout for two Medium, open in the browser, and the window waits for it.
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.holds, now.counts), (vec!["pro".to_owned()], vec![2]));
    assert_eq!(opened(&page, cx).as_deref(), Some("https://checkout.example/hold_1"));
    assert_eq!(sheet(&page, cx), Some("paying"));
    assert!(shown(cx, "plans-paying-Finish checkout in your browser") && shown(cx, "checkout-order") && shown(cx, "plans-paying-spinner"));
    // Paid, as the box says: waited for here till they're among your computers.
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    assert!(shown(cx, "checkout-confirmed"));
    pass(cx, 1);
    assert_eq!(sheet(&page, cx), Some("paying"));
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
}

/// The amount next to the stepper follows the selection. The single full-width
/// action below them submits that same plan, billing and quantity.
#[gpui::test]
fn plan_totals_follow_quantity_and_billing_into_checkout(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-yearly");
    assert!(shown(cx, "plans-total-starter-yearly-1"));
    for count in [2, 3] {
        click(cx, "plans-count-pro-more");
        assert!(shown(cx, &format!("plans-total-pro-yearly-{count}")));
    }
    assert!(shown(cx, "plans-total-starter-yearly-1"));
    click(cx, "plans-monthly");
    assert!(shown(cx, "plans-total-pro-monthly-3") && !shown(cx, "plans-total-pro-yearly-3"));
    click(cx, "plans-yearly");
    let stepper = bounds(cx, "plans-count-pro").unwrap();
    let total = bounds(cx, "plans-total-pro-yearly-3").unwrap();
    let buy = bounds(cx, "plans-buy-pro").unwrap();
    assert!(stepper.right() < total.left() && (stepper.center().y - total.center().y).abs() <= px(1.));
    assert!(buy.top() > stepper.bottom() && buy.left() <= stepper.left() && buy.right() >= total.right());
    assert!(stand_in.cloud_now().unwrap().holds.is_empty());
    click(cx, "plans-buy-pro");
    let requests = stand_in.seen_at("POST", "kuvo/account/holds");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body, Some(serde_json::json!({"plan":"pro","billing":"yearly","count":3})));
    assert_eq!(sheet(&page, cx), Some("paying"));
}

/// One of a size asks the box for no count, so a box from before counts still takes it.
#[gpui::test]
fn buying_one_asks_for_no_count(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { sandbox_limit: Some(1), ..Cloud::signed_in(Vec::new(), Licence::None) });
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-count-starter-more");
    assert!(shown(cx, "plans-total-starter-monthly-1"));
    click(cx, "plans-buy-starter");
    let requests = stand_in.seen_at("POST", "kuvo/account/holds");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body, Some(serde_json::json!({"plan":"starter","billing":"monthly"})));
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.holds, now.counts), (vec!["starter".to_owned()], vec![1]));
}

fn check_payment(page: &Entity<ComputersView>, cx: &mut VisualTestContext) {
    page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| plans.check_now(cx)));
    cx.run_until_parked();
}

fn checkout_screen(cx: &mut VisualTestContext, title: &str, waiting: bool, retry: bool) {
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|_, cx| Theme::set_appearance(appearance, cx));
        cx.run_until_parked();
        assert!(shown(cx, &format!("plans-paying-{title}")), "{title} in {appearance:?}");
        assert!(shown(cx, "checkout-browser") && shown(cx, "checkout-kuvo") && shown(cx, "checkout-order"));
        assert_eq!(shown(cx, "plans-paying-spinner"), waiting);
        assert_eq!(shown(cx, "plans-paying-again-away"), waiting);
        assert_eq!(shown(cx, "plans-paying-again"), waiting || retry);
        assert_eq!(shown(cx, "plans-paying-cancel"), title != "Payment received");
        assert_eq!(shown(cx, "checkout-confirmed"), title == "Payment received");
    }
}

#[gpui::test]
fn checkout_reopens_the_same_order_then_shows_payment_before_moving_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-buy-starter");
    checkout_screen(cx, "Finish checkout in your browser", true, false);
    click(cx, "plans-paying-again");
    checkout_screen(cx, "Reopening checkout…", true, false);
    assert_eq!(opened(&page, cx).as_deref(), Some("https://checkout.example/hold_1"));
    assert_eq!(stand_in.cloud_now().unwrap().holds, ["starter"]);
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    checkout_screen(cx, "Finish checkout in your browser", true, false);
    click(cx, "plans-paying-again");
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    checkout_screen(cx, "Payment received", false, false);
    pass(cx, 1);
    checkout_screen(cx, "Payment received", false, false);
    assert!(stand_in.cloud_now().unwrap().released.is_empty());
}

/// Rents `names` (none are in the setup yet) on the stand-in's account, and the list is read again.
fn come(stand_in: &StandIn, page: &Entity<ComputersView>, names: &[&str], cx: &mut VisualTestContext) {
    spot(stand_in, |cloud| cloud.sandboxes.extend(names.iter().map(|name| Sandbox::new(name, "pro", "monthly", "starting", "2027-01-14T00:00:00.000Z"))));
    page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
    cx.run_until_parked();
}

fn page_shown(page: &Entity<ComputersView>, cx: &VisualTestContext) -> Shown {
    page.read_with(cx, |page, _| page.shown().clone())
}

/// Paid, and never This Mac: the payment stays on screen till the first of the new sandboxes is
/// among your computers, and then its page opens (of several bought, the first).
#[gpui::test]
fn after_paying_the_first_new_sandboxs_page_opens(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = paying_beside(cx, vec![Sandbox::new("Sandbox", "pro", "monthly", "ready", "2027-01-14T00:00:00.000Z")]);
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    pass(cx, 9);
    checkout_screen(cx, "Payment received", false, false);
    assert!(shown(cx, "plans-arriving") && !shown(cx, "plans-paying-cancel"));
    assert_eq!(page_shown(&page, cx), Shown::Plans(None));
    come(&stand_in, &page, &["Sandbox 2", "Sandbox 3"], cx);
    assert_eq!(page_shown(&page, cx), Shown::Computer("sandbox:sb_Sandbox 2".into()));
    assert_eq!(sheet(&page, cx), None);
}

/// Listed before the payment was even seen here: its page all the same.
#[gpui::test]
fn a_sandbox_listed_before_its_payment_is_seen_opens_too(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = paying_beside(cx, Vec::new());
    come(&stand_in, &page, &["Sandbox"], cx);
    assert_eq!(page_shown(&page, cx), Shown::Plans(None), "nothing's said to be paid yet");
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    pass(cx, 1);
    assert_eq!(page_shown(&page, cx), Shown::Computer("sandbox:sb_Sandbox".into()));
}

/// Longer than it takes as a rule: that's said, and it can be left. Its page then opens for nobody.
#[gpui::test]
fn a_sandbox_that_takes_long_can_be_left(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = paying_beside(cx, Vec::new());
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    pass(cx, 1);
    cx.simulate_keystrokes("escape");
    assert_eq!(sheet(&page, cx), Some("paying"));
    pass(cx, 31);
    assert!(shown(cx, "checkout-says-This takes longer than usual. You don’t have to wait."));
    click(cx, "plans-paying-cancel");
    assert_eq!(sheet(&page, cx), None);
    come(&stand_in, &page, &["Sandbox"], cx);
    assert_eq!(page_shown(&page, cx), Shown::Plans(None));
}

/// Whoever went elsewhere, before or after paying, stays there, and Plans doesn't wait any more.
#[gpui::test]
fn whoever_went_elsewhere_isnt_pulled_to_the_new_sandbox(cx: &mut TestAppContext) {
    let away = |workspace: &Entity<Workspace>, topic: bool, cx: &mut VisualTestContext| match topic {
        true => {
            workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/general", window, cx));
            cx.run_until_parked();
        }
        false => show(workspace, "computer:key_studio", cx),
    };
    for (before, topic) in [(true, true), (true, false), (false, true), (false, false)] {
        let (stand_in, workspace, page, cx) = paying_beside(cx, Vec::new());
        stand_in.checkout_becomes("paid");
        if before { away(&workspace, topic, cx); }
        check_payment(&page, cx);
        pass(cx, 1);
        if !before { away(&workspace, topic, cx); }
        let place = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).selected().map(str::to_owned)));
        let stays = place(cx);
        come(&stand_in, &page, &["Sandbox"], cx);
        assert_eq!(place(cx), stays, "left before paying: {before}, for a topic: {topic}");
        show(&workspace, "plans", cx);
        assert_eq!((page_shown(&page, cx), sheet(&page, cx)), (Shown::Plans(None), None));
    }
}

/// An ended sandbox brought back is the same one: its page opens once it runs again.
#[gpui::test]
fn a_sandbox_brought_back_opens_once_it_runs(cx: &mut TestAppContext) {
    let ended = Sandbox::new("Sandbox", "pro", "monthly", "ended", "2027-01-14T00:00:00.000Z");
    let (stand_in, _, page, cx) = paying_beside(cx, vec![ended]);
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    pass(cx, 1);
    assert_eq!(page_shown(&page, cx), Shown::Plans(None));
    spot(&stand_in, |cloud| cloud.sandboxes.clear());
    come(&stand_in, &page, &["Sandbox"], cx);
    assert_eq!(page_shown(&page, cx), Shown::Computer("sandbox:sb_Sandbox".into()));
}

/// A plan that was given has no payment: it's waited for the same way, and nothing claims one.
#[gpui::test]
fn a_granted_sandbox_is_waited_for_without_a_payment(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { granted: Some("starter"), ..Cloud::signed_in(Vec::new(), Licence::None) });
    let (workspace, page, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans", cx);
    click(cx, "plans-buy-starter");
    assert!(shown(cx, "plans-paying-No payment needed") && shown(cx, "plans-arriving"));
    assert!(!shown(cx, "plans-paying-Payment received"));
    come(&stand_in, &page, &["Sandbox"], cx);
    assert_eq!(page_shown(&page, cx), Shown::Computer("sandbox:sb_Sandbox".into()));
}

#[gpui::test]
fn checkout_explains_when_to_start_again_and_when_payment_is_unknown(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-buy-starter");
    for (state, title) in [("cancelled", "Checkout cancelled"), ("expired", "Checkout expired"), ("declined", "Card declined")] {
        stand_in.checkout_becomes(state);
        check_payment(&page, cx);
        checkout_screen(cx, title, false, true);
        // (Its page in the browser may have been paid meanwhile, or still be: nothing is said for certain.)
        let says = match state {
            "cancelled" => "If you already paid, it still counts. If not, close its page in your browser.",
            "expired" => "If you already paid, it still counts. If not, close its page in your browser and start again.",
            _ => "You weren’t charged. Try a different card.",
        };
        assert!(shown(cx, &format!("checkout-says-{says}")), "{state}");
        click(cx, "plans-paying-again");
        checkout_screen(cx, "Finish checkout in your browser", true, false);
    }
    assert_eq!(stand_in.cloud_now().unwrap().holds.len(), 4);
    stand_in.cloud(Cloud::signed_out());
    check_payment(&page, cx);
    checkout_screen(cx, "Kuvo can’t confirm payment", false, false);
    click(cx, "plans-paying-cancel");
    assert_eq!(sheet(&page, cx), None);
}

#[gpui::test]
fn checkout_fits_a_narrow_window_at_the_largest_text_size(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, _, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-buy-starter");
    cx.simulate_resize(size(px(400.), px(456.)));
    cx.update(|_, cx| kuvo_ui::TextSize::set(kuvo_ui::TextSize::Larger, cx));
    cx.run_until_parked();
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|_, cx| Theme::set_appearance(appearance, cx));
        cx.run_until_parked();
        let frame = bounds(cx, "plans-paying").unwrap();
        assert!(frame.left() >= px(0.) && frame.right() <= px(400.) && frame.top() >= px(0.) && frame.bottom() <= px(456.), "{frame:?}");
        for id in ["checkout-order", "checkout-privacy", "plans-paying-cancel", "plans-paying-again"] {
            let item = bounds(cx, id).unwrap_or_else(|| panic!("{id} missing"));
            assert!(frame.contains(&item.origin) && frame.contains(&item.bottom_right()), "{id} outside the sheet");
        }
        assert!(bounds(cx, "plans-paying-cancel").unwrap().right() <= bounds(cx, "plans-paying-again").unwrap().left());
    }
    cx.update(|_, cx| kuvo_ui::TextSize::set(kuvo_ui::TextSize::Default, cx));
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
    click(cx, "plans-licence-get");
    assert_eq!(stand_in.cloud_now().unwrap().holds, vec!["licence".to_owned()]);
    page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| plans.check_now(cx)));
    cx.run_until_parked();
    assert!(shown(cx, "plans-paying-Card declined"));
    click(cx, "plans-paying-cancel");
    assert_eq!(sheet(&page, cx), None);
    // (A declined checkout isn't let go again: only one still pending is.)
    assert!(stand_in.cloud_now().unwrap().released.is_empty());
    // A pending one is.
    stand_in.checkout_becomes("pending");
    click(cx, "plans-licence-get");
    click(cx, "plans-paying-cancel");
    assert_eq!(stand_in.cloud_now().unwrap().released, vec!["lic_2".to_owned()]);
}

/// With a work licence bought on its own, the licence isn't offered again.
#[gpui::test]
fn a_licence_held_isnt_offered_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::Own));
    let (workspace, _page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-buy-pro") && !shown(cx, "plans-licence"));
    // A plan that includes one stops it renewing, said before anything is bought and in the order.
    assert!(shown(cx, "plans-own-licence"));
    click(cx, "plans-buy-pro");
    assert!(shown(cx, "checkout-line-4 CPUs · 8 GB memory · 50 GB disk · Work licence included, so yours stops renewing"));
}

/// Changing a Small to a plan that includes the licence says what becomes of one's own, as buying does.
#[gpui::test]
fn changing_to_a_plan_with_the_licence_says_what_becomes_of_your_own(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(vec![Sandbox::new("ci-runner", "starter", "monthly", "ready", "2026-12-28T00:00:00.000Z")], Licence::Own));
    let (workspace, _page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans:sub_ci-runner", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-change-licence-Medium and Large include the work licence. Pick one and yours stops renewing: it stays valid until 14 January 2027 and isn’t refunded."));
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
        Sandbox::new("smaller", "pro", "monthly", "ready", "2027-01-27T00:00:00.000Z").changing(Some("starter"), Some("monthly")),
    ], Licence::Included));
    let (workspace, page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    to_settings(cx);
    let plan = |cx: &mut VisualTestContext, key: &str| {
        click(cx, &format!("settings-computer-key_sb_{key}"));
        page.read_with(cx, |page, _| page.said("sandbox-plan")).map(|(_, words)| words).unwrap_or_default()
    };
    assert_eq!(plan(cx, "ci-runner"), "Changes to Large, billed monthly, on 28 December 2026 · includes your work licence");
    assert_eq!(plan(cx, "big-builds"), "Changes to Large, billed yearly, on 14 January 2027 · includes your work licence");
    assert_eq!(plan(cx, "plain"), "Changes to Medium on 3 January 2027");
    assert_eq!(plan(cx, "smaller"), "Changes to Small on 27 January 2027 · includes your work licence until then");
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
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(!shown(cx, "promo-card"), "no offer once a sandbox is rented");
    to_settings(cx);
    assert!(shown(cx, "settings-computer-key_sb_ci-runner") && shown(cx, "settings-computer-sandbox:sb_scratch"));
    // One getting ready says so on its row, a spinner beside it; one that's ready says nothing.
    assert!(shown(cx, "settings-computer-sandbox:sb_scratch-standing") && !shown(cx, "settings-computer-sandbox:sb_scratch-dot"));
    assert!(!shown(cx, "settings-computer-key_sb_ci-runner-standing"));
    click(cx, "settings-computer-key_sb_ci-runner");
    assert_eq!(page.read_with(cx, |page, _| page.said("sandbox-plan")), Some(("Medium sandbox · $490/yr".into(), "Renews 28 December 2026 · includes your work licence".into())));
    assert!(!page.read_with(cx, |page, _| page.head_menu()).iter().any(|action| action.label == "Remove…"), "a sandbox is cancelled, not removed");
    // Change Plan: Plans for this sandbox, its plan marked, then the box changes it.
    click(cx, "sandbox-change-plan");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(Some("sub_ci-runner".into())));
    assert!(!shown(cx, "plans-licence") && !shown(cx, "plans-buy-max"));
    assert!(shown(cx, "plans-current-pro") && shown(cx, "plans-headline"), "its own plan marked");
    click(cx, "plans-switch-max");
    assert_eq!(stand_in.cloud_now().unwrap().changed, vec![("sub_ci-runner".to_owned(), "max".to_owned())]);
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_sb_ci-runner".into()));
    // Cancel Sandbox…: asked first, then cancelled at the box.
    click(cx, "computer-menu");
    click(cx, "menu-item-Cancel Sandbox…");
    assert!(page.read_with(cx, |page, _| page.confirm_words()).is_some_and(|(title, message, _)| title == "Cancel ci-runner?" && message.contains("28 December 2026")));
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.cloud_now().unwrap().cancelled, vec!["sub_ci-runner".to_owned()]);
}

/// Settings › Kuvo Account: nobody signed in, nothing paid for, and what's paid for, each with only
/// the buttons that can be used then.
#[gpui::test]
fn settings_account_says_what_you_pay_for_and_nothing_you_havent_bought(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    let refresh = |cx: &mut VisualTestContext, cloud| {
        stand_in.cloud(cloud);
        workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
        cx.run_until_parked();
    };
    let buttons = |cx: &mut VisualTestContext, wanted: &[&str]| {
        for button in ["account-sign-in", "account-see-plans", "account-sign-out", "account-licence-cancel", "account-fix-payment", "account-billing-open"] {
            assert_eq!(shown(cx, button), wanted.contains(&button), "{button} of {wanted:?}");
        }
    };
    assert!(shown(cx, "account-signed-out"));
    buttons(cx, &["account-sign-in", "account-see-plans"]);
    // Nothing is on sale: nothing offers to buy.
    refresh(cx, Cloud { paused: true, ..Cloud::signed_out() });
    buttons(cx, &["account-sign-in"]);
    refresh(cx, Cloud { paused: true, ..Cloud::signed_in(Vec::new(), Licence::None) });
    assert!(shown(cx, "account-pays-nothing"));
    buttons(cx, &["account-sign-out"]);
    refresh(cx, Cloud::signed_in(Vec::new(), Licence::None));
    assert!(shown(cx, "account-pays-nothing") && !shown(cx, "account-licence"));
    buttons(cx, &["account-sign-out", "account-see-plans"]);
    refresh(cx, Cloud::signed_in(Vec::new(), Licence::Own));
    assert!(shown(cx, "account-licence") && !shown(cx, "account-pays-nothing"));
    buttons(cx, &["account-sign-out", "account-see-plans", "account-licence-cancel", "account-billing-open"]);
    refresh(cx, Cloud::signed_in(three(), Licence::Included));
    assert!(shown(cx, "account-licence"));
    buttons(cx, &["account-sign-out", "account-see-plans", "account-billing-open"]);
    // A payment that didn't go through is said, with the way to fix it in the place of Cancel.
    refresh(cx, Cloud { licence_due: true, ..Cloud::signed_in(Vec::new(), Licence::Own) });
    assert!(shown(cx, "account-licence-warning"));
    buttons(cx, &["account-sign-out", "account-see-plans", "account-fix-payment", "account-billing-open"]);
    click(cx, "account-fix-payment");
}

/// What's paid for that can't be read is never shown as paying nothing.
#[gpui::test]
fn settings_account_never_says_you_pay_nothing_before_it_knows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { refuse_billing: true, ..Cloud::signed_in(Vec::new(), Licence::Own) });
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-who") && !shown(cx, "account-pays-nothing") && !shown(cx, "account-licence"));
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::Own));
    click(cx, "account-paid-unread-retry");
    assert!(shown(cx, "account-licence") && !shown(cx, "account-paid-unread-retry"));
    // Known once, it stays while a later read fails.
    stand_in.cloud(Cloud { refuse_billing: true, ..Cloud::signed_in(Vec::new(), Licence::Own) });
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    assert!(shown(cx, "account-licence"));
}

/// What one account pays for is never shown under another's email: while the new account's can't be
/// read, that's said, with Try Again. Also where nobody was signed in here in between.
#[gpui::test]
fn another_accounts_plans_never_show_under_the_new_email(cx: &mut TestAppContext) {
    const ALEX: Option<(&str, &str)> = Some(("acc_2", "alex@example.com"));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let sam = || Cloud::signed_in(three(), Licence::Own);
    stand_in.cloud(sam());
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    let read = |cx: &mut VisualTestContext, cloud| {
        stand_in.cloud(cloud);
        workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
        cx.run_until_parked();
    };
    let holds = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| {
        let account = workspace.account().read(cx);
        (account.email().map(str::to_owned), account.sandboxes().len(), account.licence.is_some())
    });
    // The sidebar's offer to someone with nothing rented.
    let offered = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| {
        kuvo::plans::promo::foot_offered(workspace.account().read(cx), &kuvo::areas::Reading::Ready(Vec::new()), false)
    });
    let sams = (Some("sam@example.com".to_owned()), 2, true);
    let unread = (Some("alex@example.com".to_owned()), 0, false);
    for between in [None, Some(Cloud { holder_away: true, ..Cloud::signed_out() })] {
        read(cx, sam());
        assert_eq!(holds(cx), sams);
        assert!(shown(cx, "account-licence"));
        if let Some(between) = between {
            read(cx, between);
        }
        read(cx, Cloud { who: ALEX, refuse_billing: true, ..Cloud::signed_in(Vec::new(), Licence::None) });
        assert_eq!(holds(cx), unread);
        assert!(shown(cx, "account-paid-unread-retry"));
        assert!(!shown(cx, "account-licence") && !shown(cx, "account-pays-nothing"));
        assert!(!offered(cx), "Alex may have a sandbox already");
        stand_in.cloud(Cloud { who: ALEX, ..Cloud::signed_in(Vec::new(), Licence::None) });
        click(cx, "account-paid-unread-retry");
        assert!(shown(cx, "account-pays-nothing") && !shown(cx, "account-paid-unread-retry"));
        assert!(offered(cx));
    }
}

/// A licence bought on its own is cancelled after asking, and then says until when it's active;
/// Sign Out asks too, and signs the setup out.
#[gpui::test]
fn settings_account_cancels_and_signs_out_after_asking(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::Own));
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-page") && shown(cx, "account-who"));
    click(cx, "account-billing-open");
    click(cx, "account-licence-cancel");
    click(cx, "account-asking-keep");
    assert!(!shown(cx, "account-asking") && stand_in.cloud_now().unwrap().cancelled.is_empty());
    click(cx, "account-licence-cancel");
    click(cx, "account-asking-go");
    assert_eq!(stand_in.cloud_now().unwrap().cancelled, vec!["sub_licence".to_owned()]);
    assert!(shown(cx, "account-licence") && !shown(cx, "account-licence-cancel"), "still active until its day");
    click(cx, "account-sign-out");
    assert!(stand_in.cloud_now().unwrap().signed_in, "not before it's sure");
    click(cx, "account-asking-go");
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
        click(cx, "plans-buy-pro");
        assert_eq!(sheet(&page, cx), Some("sign-in"));
        cx.simulate_input("sam@example.com");
        click(cx, "plans-sign-in-go");
        assert!(!shown(cx, "plans-sign-in-problem"), "the code is sent");
        click(cx, "plans-sign-in-cancel");
    }
    let keys = stand_in.cloud_now().unwrap().keys;
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
}

/// A sold-out size offers Tell Me When It's Back in place of paying; signed out, signing in, then on
/// that plan's waitlist, and nothing is bought.
#[gpui::test]
fn the_waitlist_signs_in_then_joins_and_buys_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_out();
    cloud.sold_out = Some("max");
    stand_in.cloud(cloud);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-sold-out") && !shown(cx, "plans-buy-max") && !shown(cx, "plans-count-max"));
    assert!(shown(cx, "plans-buy-pro"), "the others are still on sale");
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
    assert!(shown(cx, "plans-waitlisted-max"));
}

/// Sales paused, as the box says: every size keeps its price and nothing can be bought; each offers
/// Notify Me, which signs you in and joins that plan's waitlist. The licence can't be bought either.
#[gpui::test]
fn while_sales_are_paused_nothing_can_be_bought_and_the_waitlist_still_works(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_out();
    cloud.paused = true;
    stand_in.cloud(cloud);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    // (Nothing to rent: the sidebar doesn't offer it.)
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(!shown(cx, "promo-card"));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-not-on-sale"));
    assert!(["starter", "pro", "max"].iter().all(|plan| shown(cx, &format!("plans-waitlist-{plan}")) && !shown(cx, &format!("plans-buy-{plan}")) && !shown(cx, &format!("plans-count-{plan}"))));
    assert!(!shown(cx, "plans-licence-get"), "the licence can't be bought while it isn't for sale");
    // Bought from a stale page: still nothing goes to checkout.
    page.update_in(cx, |page, _, cx| page.plans().cloned().unwrap().update(cx, |plans, cx| {
        plans.pick(Some(kuvo::plans::page::Choice::Licence), cx);
        plans.go_on(cx);
    }));
    cx.run_until_parked();
    assert_eq!(sheet(&page, cx), None);
    click(cx, "plans-waitlist-max");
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
    assert!(shown(cx, "plans-waitlisted-max") && !shown(cx, "plans-waitlist-max") && shown(cx, "plans-waitlist-pro"));
}

/// An older service may omit the pitch. Each size and its waitlist still work.
#[gpui::test]
fn plans_show_the_supplied_pitches_and_work_without_them(cx: &mut TestAppContext) {
    for older in [false, true] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
        cloud.paused = true;
        cloud.no_words = older;
        stand_in.cloud(cloud);
        let (workspace, _page, cx) = open(cx, stand_in.clone());
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
        cx.run_until_parked();
        assert!(["starter", "pro", "max"].iter().all(|plan| shown(cx, &format!("plans-tier-{plan}"))));
        for id in ["starter", "pro", "max"] {
            assert_eq!(shown(cx, &format!("plans-pitch-{id}")), !older);
            assert_eq!(shown(cx, &format!("plans-specs-{id}")), !older);
        }
        assert!(!shown(cx, "plans-points") && !shown(cx, "plans-note"));
        click(cx, "plans-waitlist-starter");
        assert_eq!(stand_in.cloud_now().unwrap().waitlisted, vec!["starter".to_owned()]);
        assert!(shown(cx, "plans-waitlisted-starter"));
    }
}

/// At the rental limit nothing more is bought, and the licence isn't offered again. With room for two, a stepper goes no higher.
#[gpui::test]
fn small_counts_towards_the_limit(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let five = ["a", "b", "c", "d", "e"].map(|name| Sandbox::new(name, "pro", "monthly", "ready", "2027-01-03T00:00:00.000Z")).to_vec();
    stand_in.cloud(Cloud::signed_in(five, Licence::Included));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-full") && !shown(cx, "plans-count-pro") && !shown(cx, "plans-total-pro-monthly-1"));
    click(cx, "plans-buy-pro");
    assert!(stand_in.cloud_now().unwrap().holds.is_empty() && sheet(&page, cx).is_none(), "its button can't be pressed");
    assert!(!shown(cx, "plans-licence") && !shown(cx, "plans-licence-get"));

    let three = ["a", "b", "c"].map(|name| Sandbox::new(name, "starter", "monthly", "ready", "2027-01-03T00:00:00.000Z")).to_vec();
    stand_in.cloud(Cloud::signed_in(three, Licence::Included));
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    for _ in 0..3 {
        click(cx, "plans-count-pro-more");
    }
    assert_eq!(page.read_with(cx, |page, cx| page.plans().map(|plans| plans.read(cx).count_of("pro"))), Some(2), "no higher than the room left");
    click(cx, "plans-buy-pro");
    assert_eq!(stand_in.cloud_now().unwrap().counts.last(), Some(&2), "no more than the room left");
}

/// A size sold out as the box reads again no longer offers to pay for it, only to tell you when
/// it's back.
#[gpui::test]
fn a_size_sold_out_after_the_page_opened_offers_its_waitlist_not_payment(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-buy-pro"));
    let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
    cloud.sold_out = Some("pro");
    stand_in.cloud(cloud);
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    assert!(!shown(cx, "plans-buy-pro") && shown(cx, "plans-waitlist-pro"), "it offers to tell you when it's back instead");
}

/// What the box refuses is said under the sizes.
#[gpui::test]
fn a_refused_waitlist_is_said_under_the_sizes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
    cloud.sold_out = Some("max");
    cloud.refuse_waitlist = true;
    stand_in.cloud(cloud);
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-waitlist-max");
    let problem = bounds(cx, "plans-problem").expect("the refusal is said");
    assert!(problem.top() >= bounds(cx, "plans-sizes").unwrap().bottom(), "under the sizes");
    assert!(stand_in.cloud_now().unwrap().waitlisted.is_empty());
}

/// A sandbox's page opened while it's getting ready follows it when it joins under its own key.
#[gpui::test]
fn a_sandbox_page_follows_it_when_it_joins(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(three(), Licence::Included));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-sandbox:sb_scratch");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("sandbox:sb_scratch".into()));
    stand_in.sandbox_joins("scratch");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Computer("key_sb_scratch".into()));
    assert!(shown(cx, "computer-head-name") && !shown(cx, "computer-missing"));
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

/// #5065: what the sandbox's box says of it, as its words: `said` merged into it, `row` into its row.
fn sandbox_saying(said: serde_json::Value, row: serde_json::Value, state: &'static str) -> Vec<Sandbox> {
    vec![Sandbox::new("Sandbox", "pro", "monthly", state, "2027-01-02T00:00:00.000Z").saying(said, row)]
}

#[gpui::test]
fn overview_groups_a_failed_renewal_with_the_plan(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rentals = sandbox_saying(serde_json::json!({}), serde_json::json!({}), "renewal_failed");
    stand_in.cloud(Cloud::signed_in(rentals, Licence::Included));
    let (_, _, cx) = open(cx, stand_in);
    to_settings(cx);
    click(cx, "settings-computer-key_sb_Sandbox");
    let warning = bounds(cx, "notice-sandbox-renewal_failed").unwrap();
    let plan = bounds(cx, "sandbox-plan").unwrap();
    assert!(bounds(cx, "computer-head-name").unwrap().bottom() < warning.top());
    assert_eq!(warning.bottom(), plan.top());
    assert!(shown(cx, "notice-sandbox-renewal_failed-action") && shown(cx, "sandbox-change-plan"));
}

/// A sandbox whose plan ended is that plan alone, from the moment it ends and whichever of its tabs
/// was open: no tabs, no switch for work from elsewhere, nothing of a server's, its files said to be
/// saved, then exported. Brought back, the tab picked before is there again. (Said here as a box
/// from before the page says it: the same facts, in the words it has.)
#[gpui::test]
fn an_ended_sandboxs_page_is_its_plan_alone(cx: &mut TestAppContext) {
    // (One with a computer behind it: its tabs are that one's.)
    let cloud = |state, reach: &str, said: serde_json::Value| {
        let mut sandbox = Sandbox::new("devbox", "pro", "monthly", state, "2027-01-02T00:00:00.000Z").saying(said, serde_json::json!({ "reach": reach, "atWork": [], "working": 0, "actions": [] }));
        sandbox.key = Some("key_devbox".into());
        Cloud::signed_in(vec![sandbox], Licence::Included)
    };
    let running = || cloud("ready", "connected", serde_json::json!({}));
    let ended = |said: serde_json::Value| cloud("ended", "away", said);
    let saving = serde_json::json!({ "planOnly": true, "savingFiles": true, "line": { "words": "Ended · Saving files…", "tone": "quiet" },
        "banner": { "title": "Plan ended for Sandbox", "exportNote": "Kuvo is saving your files for export.", "deletesAt": "", "fileName": "" } });
    let ready = serde_json::json!({ "planOnly": true, "line": { "words": "Ended · 3 days to export", "tone": "quiet" },
        "banner": { "title": "Plan ended — Sandbox deletes on 18 December 2026 (3 days left)", "deletesAt": "2026-12-18T09:00:00.000Z", "fileName": "Sandbox-export-2026-12-15.tar", "exportLabel": "Export Data", "resubscribeLabel": "Resubscribe" } });
    let mut before = ready.clone();
    before.as_object_mut().unwrap().remove("planOnly");
    let stand_in = StandIn::at(Replies::Never, NOW).with_projects();
    stand_in.cloud(running());
    let (workspace, page, cx) = open(cx, stand_in.clone());
    for tab in ["overview", "projects", "advanced"] {
        let place = format!("box/key_devbox/{tab}");
        workspace.update_in(cx, |workspace, window, cx| workspace.show_setting(&place, window, cx));
        cx.run_until_parked();
        assert!(shown(cx, "settings-tab-overview") && shown(cx, "settings-tab-advanced"), "{tab}: it runs");
        // (The last: a computer from before it said so.)
        for (said, saves) in [(&saving, true), (&ready, false), (&before, false)] {
            stand_in.cloud(ended(said.clone()));
            page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
            cx.run_until_parked();
            assert!(shown(cx, "sandbox-ended") && shown(cx, "computer-head-name"), "{tab}: {said}");
            assert!(!shown(cx, "settings-tab-overview") && !shown(cx, "settings-tab-advanced"), "{tab}: {said}");
            assert_eq!((shown(cx, "sandbox-export-note"), shown(cx, "sandbox-export"), shown(cx, "sandbox-resubscribe")), (saves, !saves, !saves), "{tab}: {said}");
            assert!(!shown(cx, "computer-menu") && !shown(cx, "settings-away"), "{tab}: {said}");
            assert!(!shown(cx, "row-other-computers"), "{tab}: {said}");
        }
        stand_in.cloud(running());
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        assert!(!shown(cx, "sandbox-ended") && shown(cx, "settings-tab-overview"), "{tab}: it's back");
        let at = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).selected().map(str::to_owned)));
        assert_eq!(at, Some(place));
    }
}

/// A granted plan draws no button whose only behaviour is an error: no Change Plan, only its one
/// plain line. It's cancelled as a paid one is, from its page.
#[gpui::test]
fn a_granted_plan_says_so_and_offers_cancel_but_no_change(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let grant = serde_json::json!({ "granted": true, "grant": { "title": "Medium sandbox · Complimentary grant", "words": "Managed outside billing, no renewal or charge." } });
    stand_in.cloud(Cloud::signed_in(sandbox_saying(grant, serde_json::json!({}), "ready"), Licence::Included));
    let (_, page, cx) = open(cx, stand_in);
    to_settings(cx);
    click(cx, "settings-computer-key_sb_Sandbox");
    assert_eq!(page.read_with(cx, |page, _| page.said("sandbox-plan")), Some(("Medium sandbox · Complimentary grant".into(), "Managed outside billing, no renewal or charge.".into())));
    assert!(!shown(cx, "sandbox-change-plan"), "no Change Plan on a granted plan");
    assert!(shown(cx, "computer-menu"), "a grant is cancelled from its page");
}

/// While sales are paused for everyone else, a grant puts its plan on sale to its account: one at a
/// time, the other sizes not on sale yet (not sold out), and taking it opens no checkout: the hold
/// is paid already, so it's straight back among your computers, where it's getting ready.
#[gpui::test]
fn a_granted_plan_is_taken_at_once_with_nothing_to_pay(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
    cloud.paused = true;
    cloud.granted = Some("starter");
    stand_in.cloud(cloud);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "plans-buy-starter"));
    assert!(!shown(cx, "plans-sold-out"), "the other sizes are paused, not sold out");
    assert!(shown(cx, "plans-waitlist-pro") && shown(cx, "plans-waitlist-max"));
    click(cx, "plans-count-starter-more");
    assert!(shown(cx, "plans-total-starter-monthly-1") && !shown(cx, "plans-total-starter-monthly-2"), "a grant of one: one at a time");
    click(cx, "plans-buy-starter");
    assert_eq!(stand_in.cloud_now().unwrap().holds, vec!["starter".to_owned()]);
    assert_eq!(opened(&page, cx), None, "nothing to pay: no checkout in the browser");
    assert!(shown(cx, "plans-paying-No payment needed") && shown(cx, "plans-arriving"), "never \"Finish paying\"");
    come(&stand_in, &page, &["Sandbox"], cx);
    assert_eq!(page_shown(&page, cx), Shown::Computer("sandbox:sb_Sandbox".into()));
}

/// Ended on a grant while sales are paused, its plan isn't on sale again, but Resubscribe (offered
/// by the box because the service says it can come back) brings it back all the same.
#[gpui::test]
fn resubscribe_on_a_grant_goes_on_while_sales_are_paused(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let ended = serde_json::json!({ "granted": true, "line": { "words": "Ended · 12 days to export", "tone": "quiet" },
        "banner": { "title": "Plan ended — Sandbox deletes on 18 December 2026 (12 days left)", "deletesAt": "2026-12-18T09:00:00.000Z", "fileName": "Sandbox-export-2026-12-06.tar", "exportLabel": "Export Data", "resubscribeLabel": "Resubscribe" } });
    let row = serde_json::json!({ "reach": "away", "title": "Ended · 12 days to export", "atWork": [], "working": 0 });
    let mut cloud = Cloud::signed_in(sandbox_saying(ended, row, "ended"), Licence::Included);
    cloud.paused = true;
    stand_in.cloud(cloud);
    let (_, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-key_sb_Sandbox");
    // (Its grant was used: the stand-in's service takes the hold back on it.)
    let mut cloud = stand_in.cloud_now().unwrap();
    cloud.granted = Some("pro");
    stand_in.cloud(cloud);
    click(cx, "sandbox-resubscribe");
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.holds, now.resubscribed), (vec!["pro".to_owned()], vec!["sb_Sandbox".to_owned()]), "brought back, not stopped at \"not on sale\"");
    assert_eq!(opened(&page, cx), None);
    assert_eq!((page_shown(&page, cx), sheet(&page, cx)), (Shown::Plans(None), Some("paying")), "waited for till it runs");
}

/// On standby a sandbox is available, never away: no "away" on its row, its page says so quietly.
#[gpui::test]
fn a_sandbox_on_standby_is_available_not_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let standby = serde_json::json!({ "standby": { "words": "Standby · wakes automatically" } });
    let row = serde_json::json!({ "reach": "away", "title": "Available", "reachTitles": { "away": "Available" }, "atWork": [], "working": 0 });
    stand_in.cloud(Cloud::signed_in(sandbox_saying(standby, row, "ready"), Licence::Included));
    let (_, page, cx) = open(cx, stand_in);
    to_settings(cx);
    assert!(!shown(cx, "settings-computer-key_sb_Sandbox-standing"), "on standby it's available: the sidebar says nothing of it being away");
    click(cx, "settings-computer-key_sb_Sandbox");
    assert_eq!(page.read_with(cx, |page, _| page.shown_line()), Some("Standby · wakes automatically".into()));
}

/// The page of the sandbox whose plan ended, in one of its states.
fn ended_page<'a>(state: &str, cx: &'a mut TestAppContext) -> (StandIn, Entity<Workspace>, Entity<ComputersView>, &'a mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(kuvo::stand_in::ended::cloud(state));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-key_sb_Sandbox");
    (stand_in, workspace, page, cx)
}

/// What the page has besides its words, in each state: its buttons (and only those), and the faces
/// or, where no bot of it is known, its own mark. Opening it asks the sandbox nothing.
#[gpui::test]
fn an_ended_sandboxs_page_has_its_one_strong_button_and_its_export_in_every_state(cx: &mut TestAppContext) {
    const PARTS: &[&str] = &["sandbox-resubscribe", "sandbox-billing", "sandbox-export", "sandbox-export-words", "sandbox-export-cancel", "sandbox-export-reveal", "sandbox-export-retry", "sandbox-export-note", "sandbox-export-problem"];
    let expected: &[(&str, &[&str])] = &[
        ("bots", &["sandbox-resubscribe", "sandbox-export"]),
        ("last-day", &["sandbox-resubscribe", "sandbox-export"]),
        ("no-bots", &["sandbox-resubscribe", "sandbox-export"]),
        ("one-bot", &["sandbox-resubscribe", "sandbox-export"]),
        ("many-bots", &["sandbox-resubscribe", "sandbox-export"]),
        ("yearly", &["sandbox-resubscribe", "sandbox-export"]),
        ("given", &["sandbox-resubscribe", "sandbox-export"]),
        ("saving", &["sandbox-resubscribe", "sandbox-export"]),
        ("unknown", &["sandbox-resubscribe", "sandbox-export"]),
        ("exporting", &["sandbox-resubscribe", "sandbox-export-words", "sandbox-export-cancel"]),
        ("verifying", &["sandbox-resubscribe", "sandbox-export-words", "sandbox-export-cancel"]),
        ("saved", &["sandbox-resubscribe", "sandbox-export-words", "sandbox-export-reveal"]),
        ("failed", &["sandbox-resubscribe", "sandbox-export-words", "sandbox-export-retry"]),
        ("payment", &["sandbox-billing", "sandbox-export"]),
        ("stuck", &["sandbox-export"]),
        ("elsewhere", &["sandbox-resubscribe", "sandbox-export-note"]),
        ("main", &[]),
        ("before", &["sandbox-resubscribe", "sandbox-export"]),
    ];
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(kuvo::stand_in::ended::cloud("bots"));
    let (_, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-key_sb_Sandbox");
    for (state, parts) in expected {
        stand_in.cloud(kuvo::stand_in::ended::cloud(state));
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        assert_eq!(PARTS.iter().copied().filter(|part| shown(cx, part)).collect::<Vec<_>>(), *parts, "{state}");
        assert!(shown(cx, "sandbox-ended-title") && !shown(cx, "sandbox-plan") && !shown(cx, "sandbox-change-plan") && !shown(cx, "computer-menu"), "{state}: that page alone");
        let bots = match *state { "no-bots" | "main" | "before" => 0, "one-bot" => 1, _ => 4 };
        assert_eq!((faces(cx), shown(cx, "sandbox-asleep-mark")), (bots, bots == 0), "{state}");
        assert_eq!(page.read_with(cx, |page, _| page.shown_line_urgent()), matches!(*state, "last-day" | "main"), "{state}: red in its last day only, or while it's still the main computer");
        // Its row in the list: how it stands, then its dot, with room left for its name.
        let (row, standing, dot) = (bounds(cx, "settings-computer-key_sb_Sandbox").unwrap(), bounds(cx, "settings-computer-key_sb_Sandbox-standing").unwrap(), bounds(cx, "settings-computer-key_sb_Sandbox-dot").unwrap());
        assert!(dot.right() <= row.right() && standing.right() <= dot.left(), "{state}: {standing:?} {dot:?} in {row:?}");
        assert!(standing.left() - row.left() >= px(60.), "{state}: its name is there: {standing:?} in {row:?}");
    }
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_sb_Sandbox/connect").is_empty(), "never woken");
}

/// How many faces the page shows.
fn faces(cx: &mut VisualTestContext) -> usize {
    (0..100).filter(|at| shown(cx, &format!("sandbox-asleep-bot_{at}"))).count()
}

/// However many bots sleep there, one row of the same height: as many faces as fit, then how many
/// more, and the title counts to the same number. Fewer in the narrowest window.
#[gpui::test]
fn an_ended_sandboxs_page_keeps_one_row_for_any_number_of_bots(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("one-bot", cx);
    let (row, resubscribe) = (bounds(cx, "sandbox-asleep-bot_0").unwrap(), bounds(cx, "sandbox-resubscribe").unwrap());
    let title = |cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.ended_words().unwrap().0);
    let more = |cx: &mut VisualTestContext| (1..100).find(|more| shown(cx, &format!("sandbox-asleep-more-{more}")));
    for (state, wide, narrow, words) in [
        ("two-bots", (2, None), (2, None), "Juno and Wren are asleep"),
        ("three-bots", (3, None), (3, None), "Juno, Wren and Scout are asleep"),
        ("bots", (4, None), (4, None), "Juno, Wren, Scout and Otto are asleep"),
        ("five-bots", (5, None), (3, Some(2)), "Juno, Wren, Scout and 2 more are asleep"),
        ("six-bots", (4, Some(2)), (3, Some(3)), "Juno, Wren, Scout and 3 more are asleep"),
        ("hundred", (4, Some(96)), (3, Some(97)), "Juno, Wren, Scout and 97 more are asleep"),
    ] {
        stand_in.cloud(kuvo::stand_in::ended::cloud(state));
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        assert_eq!(((faces(cx), more(cx)), title(cx)), (wide, words.to_owned()), "{state}");
        assert_eq!(bounds(cx, "sandbox-asleep-bot_0").unwrap().top(), row.top(), "{state}");
        assert_eq!(bounds(cx, "sandbox-resubscribe").unwrap(), resubscribe, "{state}: nothing under the row moves");
        cx.simulate_resize(size(px(720.), px(1400.)));
        cx.run_until_parked();
        assert_eq!((faces(cx), more(cx)), narrow, "{state}, in the narrowest window");
        cx.simulate_resize(size(px(1280.), px(1400.)));
        cx.run_until_parked();
    }
}

/// Names as people give them: a long one is cut under its face, the title keeps to two lines with
/// its count, one whose look can't be read has a face all the same, and a namesake its own.
#[gpui::test]
fn any_name_keeps_its_place_on_an_ended_sandboxs_page(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("bots", cx);
    for (text, width) in [(kuvo_ui::TextSize::Default, 1280.), (kuvo_ui::TextSize::Default, 720.), (kuvo_ui::TextSize::Larger, 720.)] {
        cx.update(|_, cx| kuvo_ui::TextSize::set(text, cx));
        cx.simulate_resize(size(px(width), px(1400.)));
        for state in ["long-names", "other-names", "same-names", "no-look", "long-sandbox"] {
            stand_in.cloud(kuvo::stand_in::ended::cloud(state));
            page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
            cx.run_until_parked();
            let whole = bounds(cx, "sandbox-ended").unwrap();
            let lines = bounds(cx, "sandbox-ended-title").unwrap().size.height - kuvo_ui::theme::space::S8;
            assert!(lines <= kuvo_ui::TypeSize::Title.line_height() * 2. + px(1.), "{state} at {width}: {lines:?}");
            let mut last = whole.left();
            for at in 0..faces(cx) {
                let (face, name) = (bounds(cx, &format!("sandbox-asleep-bot_{at}")).unwrap(), bounds(cx, &format!("sandbox-asleep-bot_{at}-name")).unwrap());
                assert!(face.left() >= last && face.right() <= whole.right(), "{state} at {width}: {at} in its own place");
                assert!(name.left() >= face.left() && name.right() <= face.right(), "{state} at {width}: {at}'s name under its face");
                last = face.right();
            }
            for part in ["sandbox-ended-words", "sandbox-resubscribe", "sandbox-export"] {
                let part = bounds(cx, part).unwrap();
                assert!(part.left() >= whole.left() && part.right() <= whole.right(), "{state} at {width}: {part:?} in {whole:?}");
            }
        }
        assert_eq!(page.read_with(cx, |page, _| page.ended_words().unwrap().0.contains("is asleep")), true);
    }
    stand_in.cloud(kuvo::stand_in::ended::cloud("same-names"));
    page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
    cx.run_until_parked();
    assert_eq!(faces(cx), 3);
}

/// In the smallest window the app has, Resubscribe is there without scrolling; with the largest
/// text everything is still reached by scrolling.
#[gpui::test]
fn resubscribe_shows_without_scrolling_in_the_smallest_window(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("bots", cx);
    cx.simulate_resize(size(px(720.), px(480.)));
    for state in ["bots", "hundred", "long-names", "no-bots", "last-day"] {
        stand_in.cloud(kuvo::stand_in::ended::cloud(state));
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        let button = bounds(cx, "sandbox-resubscribe").unwrap_or_else(|| panic!("{state}: Resubscribe isn't drawn"));
        assert!(button.bottom() <= px(480.), "{state}: {button:?}");
    }
    cx.update(|_, cx| kuvo_ui::TextSize::set(kuvo_ui::TextSize::Larger, cx));
    cx.run_until_parked();
    let at = bounds(cx, "sandbox-ended").unwrap().center().x;
    cx.simulate_event(gpui::ScrollWheelEvent { position: gpui::point(at, px(300.)), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))), ..Default::default() });
    cx.run_until_parked();
    assert!(bounds(cx, "sandbox-export").unwrap().bottom() <= px(480.), "the last of it is reached");
}

/// Two whose plans ended at once: each page has its own bots only.
#[gpui::test]
fn two_ended_sandboxes_each_show_their_own_bots(cx: &mut TestAppContext) {
    let (_, _, page, cx) = ended_page("two-sandboxes", cx);
    let title = |cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.ended_words().unwrap().0);
    assert_eq!((faces(cx), title(cx)), (4, "Juno, Wren, Scout and Otto are asleep".into()));
    click(cx, "settings-computer-key_sb_Sandbox 2");
    assert_eq!((faces(cx), title(cx)), (1, "Juno is asleep".into()));
}

/// An export says how it goes where Export Data was: nothing above it moves, whatever it says.
#[gpui::test]
fn an_export_goes_on_in_its_buttons_place(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("bots", cx);
    let above = |cx: &mut VisualTestContext| ["sandbox-ended-title", "sandbox-ended-words", "sandbox-resubscribe"].map(|part| bounds(cx, part).unwrap());
    let (before, button) = (above(cx), bounds(cx, "sandbox-export").unwrap());
    assert_eq!(page.read_with(cx, |page, _| page.shown_line()), Some("Plan ended · 3 days left".into()));
    for state in ["exporting", "verifying", "saved", "failed"] {
        stand_in.cloud(kuvo::stand_in::ended::cloud(state));
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        assert_eq!(above(cx), before, "{state}: nothing moves");
        let said = bounds(cx, "sandbox-export-words").unwrap();
        assert!((said.center().y - button.center().y).abs() < px(2.), "{state}: in the button's place, not under it");
        assert_eq!(page.read_with(cx, |page, _| page.shown_line()), Some("Plan ended · 3 days left".into()), "{state}: its days stay said");
    }
}

/// In a narrow window everything stays inside the page, many bots in their one row.
#[gpui::test]
fn an_ended_sandboxs_page_fits_a_narrow_window(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("bots", cx);
    cx.simulate_resize(size(px(720.), px(720.)));
    cx.run_until_parked();
    for (state, last) in [("bots", "bot_3"), ("many-bots", "more-17"), ("exporting", "bot_3"), ("failed", "bot_3")] {
        stand_in.cloud(kuvo::stand_in::ended::cloud(state));
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        let whole = bounds(cx, "sandbox-ended").unwrap();
        let (first, last) = (bounds(cx, "sandbox-asleep-bot_0").unwrap(), bounds(cx, &format!("sandbox-asleep-{last}")).unwrap());
        assert_eq!(first.top(), last.top(), "{state}: one row");
        assert!(first.left() >= whole.left() && last.right() <= whole.right(), "{state}: {first:?} {last:?} in {whole:?}");
        for part in ["sandbox-ended-words", "sandbox-resubscribe", "sandbox-export", "sandbox-export-words", "sandbox-export-cancel", "sandbox-export-retry"] {
            if let Some(part) = bounds(cx, part) {
                assert!(part.left() >= whole.left() && part.right() <= whole.right(), "{state}: {part:?} in {whole:?}");
            }
        }
    }
}

/// Resubscribe brings that same sandbox back: checkout for it on its own plan, at once. One whose
/// files are still being saved, or not known to come back yet, waits.
#[gpui::test]
fn resubscribe_on_an_ended_sandboxs_page_brings_it_back(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("saving", cx);
    for waits in ["saving", "unknown"] {
        stand_in.cloud(kuvo::stand_in::ended::cloud(waits));
        page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
        cx.run_until_parked();
        click(cx, "sandbox-resubscribe");
        assert!(stand_in.cloud_now().unwrap().holds.is_empty(), "{waits}: not yet");
    }
    stand_in.cloud(kuvo::stand_in::ended::cloud("bots"));
    page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
    cx.run_until_parked();
    click(cx, "sandbox-resubscribe");
    assert_eq!((page_shown(&page, cx), sheet(&page, cx)), (Shown::Plans(None), Some("paying")));
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.holds, now.resubscribed), (vec!["pro".to_owned()], vec!["sb_Sandbox".to_owned()]));
}

/// Ended because its payment failed, it offers Update Payment rather than Resubscribe: the service
/// brings back only a cancelled plan, and paying the unpaid one brings this one back.
#[gpui::test]
fn an_ended_plan_with_a_payment_issue_offers_to_update_payment(cx: &mut TestAppContext) {
    let (stand_in, _, page, cx) = ended_page("payment", cx);
    click(cx, "sandbox-billing");
    assert_ne!(page_shown(&page, cx), Shown::Plans(None), "billing opens in the browser, not Plans");
    assert_eq!(stand_in.seen_at("POST", "kuvo/account/billing/portal").len(), 1);
    assert!(stand_in.cloud_now().unwrap().holds.is_empty(), "nothing is bought");
}

/// Kuvo Account says of an ended sandbox until when it's kept, never that it renews, one that was
/// given too.
#[gpui::test]
fn kuvo_account_says_until_when_an_ended_sandbox_is_kept(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(kuvo::stand_in::ended::cloud("bots"));
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    for (state, words) in [("bots", "Ended. Kept until 17 November 2026."), ("given", "Ended. Kept until 17 November 2026."), ("saving", "Ended. Its files are being saved.")] {
        stand_in.cloud(kuvo::stand_in::ended::cloud(state));
        let account = workspace.read_with(cx, |workspace, _| workspace.account().clone());
        account.update(cx, |account, cx| account.refresh(cx));
        cx.run_until_parked();
        let said = account.read_with(cx, |account, _| account.ended_sandboxes().map(|sandbox| sandbox.paid.as_ref().unwrap().words.clone()).collect::<Vec<_>>());
        assert_eq!(said, [words], "{state}");
        assert!(shown(cx, "account-sandbox-sb_Sandbox"), "{state}: its row is there");
    }
}

/// Over a conversation on an ended sandbox: the strong button brings that same sandbox back as its
/// page's does (or opens its billing, where its last payment is due), with Export Data beside it.
#[gpui::test]
fn the_bar_over_a_conversation_brings_back_its_sandbox(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(kuvo::stand_in::ended::cloud("payment"));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    let over = |cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_recipes", window, cx));
        cx.run_until_parked();
        workspace.update(cx, |workspace, cx| {
            let view = workspace.conversation().expect("the conversation").clone();
            let conversation = kuvo::stand_in::ended::conversation(view.read(cx).client(), "ses_recipes");
            view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
        });
        cx.run_until_parked();
    };
    over(cx);
    assert!(shown(cx, "conversation-sandbox-export") && !shown(cx, "conversation-sandbox-resubscribe"));
    click(cx, "conversation-sandbox-billing");
    assert_eq!(page_shown(&page, cx), Shown::Computer("key_sb_Sandbox".into()));
    assert_eq!(stand_in.seen_at("POST", "kuvo/account/billing/portal").len(), 1, "its billing opens");
    stand_in.cloud(kuvo::stand_in::ended::cloud("bots"));
    page.update(cx, |_, cx| cx.emit(ComputersEvent::ReadAgain));
    cx.run_until_parked();
    over(cx);
    assert!(shown(cx, "conversation-sandbox-export") && !shown(cx, "conversation-sandbox-billing"));
    click(cx, "conversation-sandbox-resubscribe");
    assert_eq!((page_shown(&page, cx), sheet(&page, cx)), (Shown::Plans(None), Some("paying")));
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.holds, now.resubscribed), (vec!["pro".to_owned()], vec!["sb_Sandbox".to_owned()]));
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_sb_Sandbox/connect").is_empty(), "never woken");
}

/// In a narrow window the bar's words keep a readable width, and its buttons go under them.
#[gpui::test]
fn the_bar_over_a_conversation_fits_a_narrow_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(kuvo::stand_in::ended::cloud("bots"));
    let (workspace, _, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_recipes", window, cx));
    cx.run_until_parked();
    workspace.update(cx, |workspace, cx| {
        let view = workspace.conversation().expect("the conversation").clone();
        let conversation = kuvo::stand_in::ended::conversation(view.read(cx).client(), "ses_recipes");
        view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    });
    cx.run_until_parked();
    let icon = |cx: &mut VisualTestContext| bounds(cx, "conversation-sandbox-ended-icon").unwrap();
    let button = |cx: &mut VisualTestContext| bounds(cx, "conversation-sandbox-resubscribe").unwrap();
    assert!((button(cx).center().y - icon(cx).center().y).abs() < px(4.), "beside the words where there's room");
    cx.simulate_resize(size(px(720.), px(720.)));
    cx.run_until_parked();
    let bar = bounds(cx, "conversation-sandbox-ended").unwrap();
    assert!(button(cx).top() > icon(cx).bottom() + px(16.), "under them where there isn't");
    assert!(button(cx).right() <= bar.right() && bounds(cx, "conversation-sandbox-export").unwrap().left() >= bar.left());
}

/// A conversation on a sandbox opened while it's on standby: its last copy at once, its box's
/// words for waking it where it was opened (no "isn't answering"), Try Again once given up on, and
/// nothing once it's live.
#[gpui::test]
fn a_conversation_on_a_sandbox_says_it_wakes_then_shows_it_live(cx: &mut TestAppContext) {
    use kuvo_box::follow::ConversationUpdate;
    use kuvo_box::messages::{Away, AwayComputer, RentalWake};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().cloned()).expect("the conversation");
    let client = view.read_with(cx, |view, _| view.client().clone());
    let live = kuvo::conversation::read_now(&client, "ses_signup").expect("the conversation");
    let waking = |state: &str, message: &str, retry: Option<&str>| {
        let mut conversation = live.clone();
        conversation.away = Some(Away { computer: AwayComputer { id: "key_sb_Sandbox".into(), name: "Sandbox".into() }, last_seen: Some(NOW - 60_000.), updating: false, back_at: None, standby: true, missing: false });
        conversation.wake = Some(RentalWake { state: state.into(), message: message.into(), retry: retry.map(str::to_owned) });
        ConversationUpdate::Conversation(conversation)
    };
    let said = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.wake().map(|wake| wake.message.clone()));
    view.update(cx, |view, cx| view.take(waking("starting", "Waking Sandbox…", None), cx));
    cx.run_until_parked();
    assert_eq!(said(cx).as_deref(), Some("Waking Sandbox…"));
    assert!(shown(cx, "rental-wake") && !shown(cx, "rental-wake-again"));
    assert_eq!(view.read_with(cx, |view, cx| view.composer().read(cx).picker_notice()), None, "never said to be away or not answering");
    view.update(cx, |view, cx| view.take(waking("delayed", "Taking longer than usual…", None), cx));
    cx.run_until_parked();
    assert_eq!(said(cx).as_deref(), Some("Taking longer than usual…"));
    view.update(cx, |view, cx| view.take(waking("retry", "Couldn’t wake Sandbox", Some("Try Again")), cx));
    cx.run_until_parked();
    assert!(shown(cx, "rental-wake-again"), "Try Again once it's given up on");
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(live.clone()), cx));
    cx.run_until_parked();
    assert_eq!(said(cx), None);
    assert!(!shown(cx, "rental-wake"), "the waking state clears once it's live");
}

/// The panel's Files and terminal tabs on a sandbox being woken say so as its conversation does:
/// the box's words, Try Again once given up on (asked of this computer's box), nothing once live,
/// and a terminal that couldn't start meanwhile starts then.
#[gpui::test]
fn files_and_terminals_on_a_waking_sandbox_say_it_wakes(cx: &mut TestAppContext) {
    use kuvo::panel::Kind;
    use kuvo::terminal::TerminalState;
    use kuvo_box::follow::ConversationUpdate;
    use kuvo_box::messages::{Away, AwayComputer, RentalWake};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().cloned()).expect("the conversation");
    let client = view.read_with(cx, |view, _| view.client().clone());
    let live = kuvo::conversation::read_now(&client, "ses_signup").expect("the conversation");
    let waking = |state: &str, message: &str, retry: Option<&str>| {
        let mut conversation = live.clone();
        conversation.away = Some(Away { computer: AwayComputer { id: "key_sb_Sandbox".into(), name: "Sandbox".into() }, last_seen: Some(NOW - 60_000.), updating: false, back_at: None, standby: true, missing: false });
        conversation.wake = Some(RentalWake { state: state.into(), message: message.into(), retry: retry.map(str::to_owned) });
        ConversationUpdate::Conversation(conversation)
    };
    let said = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        shown(cx, "panel-rental-wake")
    };
    workspace.update_in(cx, |workspace, _, cx| workspace.show_panel(Kind::Files, cx));
    view.update(cx, |view, cx| view.take(waking("starting", "Waking Sandbox…", None), cx));
    assert!(said(cx), "Files says it wakes");
    assert!(shown(cx, "panel-rental-wake-spinner") && !shown(cx, "panel-rental-wake-again"), "a small spinner while it wakes, over the files it shows");
    stand_in.terminals_refused_as(Some((503, serde_json::json!({ "message": "Sandbox is waking." }))));
    workspace.update_in(cx, |workspace, _, cx| workspace.panel().update(cx, |panel, cx| panel.open(Kind::Terminal(1), cx)));
    view.update(cx, |view, cx| view.take(waking("retry", "Couldn’t wake Sandbox", Some("Try Again")), cx));
    assert!(said(cx) && !shown(cx, "terminal-failed") && !shown(cx, "panel-notices"), "a terminal says it too, in its place and once");
    click(cx, "panel-rental-wake-retry");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/key_sb_Sandbox/connect").len(), 1, "Try Again asks this computer's box to wake it");
    cx.run_until_parked();
    let terminal = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).terminal()).expect("its terminal");
    assert!(terminal.read_with(cx, |terminal, _| terminal.state()) != TerminalState::Running, "no shell while it wakes");
    stand_in.terminals_refused_as(None);
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(live.clone()), cx));
    assert!(!said(cx), "nothing once it's live");
    assert_eq!(terminal.read_with(cx, |terminal, _| terminal.state()), TerminalState::Running, "its terminal starts once it's live");
}

/// Add a Computer offers one in the cloud under the two free ways while they're sold, and opens
/// Plans. In a narrow window each part still has room for its words.
#[gpui::test]
fn adding_a_computer_offers_one_from_kuvo_while_theyre_sold(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (_workspace, page, cx) = open(cx, stand_in);
    to_settings(cx);
    click(cx, "settings-add-machine");
    assert!(shown(cx, "add-code") && shown(cx, "add-rent") && shown(cx, "add-rent-from"));
    assert!(bounds(cx, "add-ways").unwrap().bottom() < bounds(cx, "add-rent").unwrap().top());
    cx.simulate_resize(size(px(640.), px(1200.)));
    cx.run_until_parked();
    let (words, button) = (bounds(cx, "add-join-words").unwrap(), bounds(cx, "add-join-go").unwrap());
    assert!(words.size.width >= px(200.) && words.bottom() <= button.top(), "the button goes under the words: {words:?} {button:?}");
    assert!(bounds(cx, "add-rent").unwrap().bottom() < bounds(cx, "add-join").unwrap().top());
    click(cx, "add-rent-go");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
}

/// Nothing is said of them while they aren't sold.
#[gpui::test]
fn adding_a_computer_says_nothing_of_kuvos_while_none_are_sold(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { paused: true, ..Cloud::signed_out() });
    let (_workspace, _page, cx) = open(cx, stand_in);
    to_settings(cx);
    click(cx, "settings-add-machine");
    assert!(shown(cx, "add-code") && !shown(cx, "add-rent"));
}

/// The card at the sidebar's foot offers computers from Kuvo while sales are open and nothing's
/// rented; × puts it away for good, on every page.
#[gpui::test]
fn the_offer_at_the_sidebars_foot_is_closed_for_good(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (_workspace, _page, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(shown(cx, "promo-card"));
    click(cx, "promo-card-close");
    assert!(!shown(cx, "promo-card"));
    assert!(cx.update(|_, cx| kuvo::yours::now(cx).offer_closed), "kept in your settings");
    click(cx, "column-queue");
    assert!(!shown(cx, "promo-card"));
}

/// The column's Computers from Kuvo, beside the rings, opens Plans, by click and by keyboard. It's
/// not in the ⋯ menu too.
#[gpui::test]
fn the_cloud_beside_the_rings_opens_plans(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, page, cx) = open(cx, stand_in.clone());
    click(cx, "column-more");
    assert!(shown(cx, "menu-item-Help") && !shown(cx, "menu-item-Computers from Kuvo"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "column-cloud");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));

    // Shift-Tab from ⋯ is on it, and Return opens it.
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("add", window, cx));
    click(cx, "leave-settings");
    click(cx, "column-more");
    cx.simulate_keystrokes("escape shift-tab enter");
    // (What has the keyboard is pressed as the key comes up.)
    cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
}

/// The cloud stays in reach in every width of the column: right after the rings, which give way to
/// it, apart from them as the other buttons are, and with no plan at all.
#[gpui::test]
fn the_cloud_stays_beside_the_rings_at_every_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    let widths = [420., 280., 216.];
    for width in widths {
        cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SidebarWidth(width), cx));
        workspace.update_in(cx, |_, _, cx| cx.notify());
        cx.run_until_parked();
        let foot = ["more-rings", "column-cloud", "column-more", "column-settings"].map(|name| bounds(cx, name).unwrap_or_else(|| panic!("{name} at {width}")));
        assert!(foot.windows(2).all(|pair| pair[0].right() < pair[1].left()), "at {width}: {foot:?}");
        assert!((foot[1].left() - foot[0].right() - (foot[3].left() - foot[2].right())).abs() <= px(1.), "as far from the rings as ⋯ is from Settings, at {width}: {foot:?}");
        assert_eq!(foot[1].size, foot[2].size);
        assert!(shown(cx, "ring-0") && foot[3].right() <= px(width));
    }
    // Down to a strip of faces: under the ring, over ⋯.
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SidebarWidth(kuvo::sidebar::COMPACT_WIDTH), cx));
    workspace.update_in(cx, |_, _, cx| cx.notify());
    cx.run_until_parked();
    let foot = ["ring-0", "column-cloud", "column-more", "column-settings"].map(|name| bounds(cx, name).unwrap_or_else(|| panic!("{name} in the strip")));
    assert!(foot.windows(2).all(|pair| pair[0].bottom() < pair[1].top()), "{foot:?}");
}

/// With no plan connected the cloud is after the empty ring that signs in.
#[gpui::test]
fn the_cloud_is_there_with_no_plan_connected(cx: &mut TestAppContext) {
    let stand_in = StandIn::empty(Replies::Never);
    stand_in.cloud(Cloud::signed_out());
    let (_workspace, page, cx) = open(cx, stand_in);
    assert!(bounds(cx, "no-accounts").unwrap().right() < bounds(cx, "column-cloud").unwrap().left());
    click(cx, "column-cloud");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
}

/// The cloud stays the way into Plans while sales are paused: Plans says what's coming
/// and lets you join the waitlist. The sidebar's offer card still waits for sales to open.
#[gpui::test]
fn the_cloud_opens_plans_while_sales_are_paused(cx: &mut TestAppContext) {
    let paused = StandIn::at(Replies::Never, NOW);
    let mut cloud = Cloud::signed_out();
    cloud.paused = true;
    paused.cloud(cloud);
    let (_workspace, page, cx) = open(cx, paused);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(!shown(cx, "promo-card"), "the sidebar's offer card waits for sales");
    click(cx, "column-cloud");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Plans(None));
    assert!(shown(cx, "plans-page") && shown(cx, "plans-not-on-sale"));
}

#[gpui::test]
fn account_entry_signs_up_and_back_in_without_choosing_a_plan(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-signed-out"));
    click(cx, "account-sign-in");
    click(cx, "plans-sign-in-cancel");
    assert!(!shown(cx, "plans-sign-in-go") && stand_in.cloud_now().unwrap().sent.is_empty());

    // A new address makes an account, a known one signs in: the same way in.
    for _ in 0..2 {
        click(cx, "account-sign-in");
        cx.simulate_input("sam");
        click(cx, "plans-sign-in-go");
        assert!(shown(cx, "plans-sign-in-problem"));
        cx.simulate_input("@example.com");
        click(cx, "plans-sign-in-go");
        assert!(!shown(cx, "plans-sign-in-problem"));
        cx.simulate_input("WRONG000");
        click(cx, "plans-sign-in-go");
        assert!(shown(cx, "plans-sign-in-problem"));
        cx.simulate_input("ABCD1234");
        click(cx, "plans-sign-in-go");
        assert!(shown(cx, "account-who") && !shown(cx, "plans-sign-in-go"));
        assert!(!shown(cx, "account-signed-out") && !shown(cx, "plans-page"));
        let cloud = stand_in.cloud_now().unwrap();
        assert!(cloud.signed_in && cloud.holds.is_empty() && cloud.waitlisted.is_empty());
        click(cx, "account-sign-out");
        click(cx, "account-asking-go");
    }
    assert_eq!(stand_in.cloud_now().unwrap().sent, ["sam@example.com", "sam@example.com"]);
    click(cx, "account-see-plans");
    assert!(shown(cx, "plans-page"));
}

#[gpui::test]
fn account_entry_waits_for_a_fresh_signed_out_answer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_out());
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-sign-in"));
    stand_in.cloud(Cloud { refuse_me: true, ..Cloud::signed_out() });
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    assert!(!shown(cx, "account-signed-out") && !shown(cx, "account-sign-in"));
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    click(cx, "account-unread-retry");
    assert!(shown(cx, "account-who"));
}

#[gpui::test]
fn account_entry_offers_only_sign_in_when_the_holder_is_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { holder_away: true, ..Cloud::signed_out() });
    let (workspace, _, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "account-holder-away") && shown(cx, "account-sign-in"));
    assert!(!shown(cx, "account-see-plans") && !shown(cx, "account-unread-retry"));
    click(cx, "account-sign-in");
    cx.simulate_input("sam@example.com");
    click(cx, "plans-sign-in-go");
    cx.simulate_input("ABCD1234");
    click(cx, "plans-sign-in-go");
    assert!(shown(cx, "account-who") && !shown(cx, "account-holder-away"));
    assert!(stand_in.cloud_now().unwrap().holds.is_empty());
}

/// All three orders stay independent at the narrower desktop width.
#[gpui::test]
fn each_column_orders_its_own_quantity(cx: &mut TestAppContext) {
    for id in ["starter", "pro", "max"] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
        let (workspace, _page, cx) = open(cx, stand_in.clone());
        cx.simulate_resize(size(px(1000.), px(900.)));
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
        cx.run_until_parked();
        click(cx, "plans-yearly");
        click(cx, &format!("plans-count-{id}-more"));
        for other in ["starter", "pro", "max"] {
            let count = if other == id { 2 } else { 1 };
            assert!(shown(cx, &format!("plans-total-{other}-yearly-{count}")));
            let buy = bounds(cx, &format!("plans-buy-{other}")).unwrap();
            let specs = bounds(cx, &format!("plans-specs-{other}")).unwrap();
            assert!(buy.bottom() < specs.top());
        }
        click(cx, &format!("plans-buy-{id}"));
        let requests = stand_in.seen_at("POST", "kuvo/account/holds");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].body, Some(serde_json::json!({"plan":id,"billing":"yearly","count":2})));
    }
}

/// All three columns' buttons line up on one line, and their specs start on one line, whatever
/// the description's length: a longer pitch moves every column down together.
#[gpui::test]
fn plans_columns_line_up_their_buttons_and_specs_whatever_the_pitch_length(cx: &mut TestAppContext) {
    for paused in [false, true] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
        cloud.paused = paused;
        stand_in.cloud(cloud);
        let (workspace, _page, cx) = open(cx, stand_in);
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
        cx.run_until_parked();
        let starter = bounds(cx, "plans-pitch-starter").unwrap();
        let pro = bounds(cx, "plans-pitch-pro").unwrap();
        assert!(starter.size.height > pro.size.height, "the longer pitch wraps to more lines");
        let mut button = |id: &str| bounds(cx, &format!("plans-{}-{id}", if paused { "waitlist" } else { "buy" })).unwrap().top();
        let first = button("starter");
        for other in [button("pro"), button("max")] {
            assert!((first - other).abs() <= px(1.), "the buttons start on one line");
        }
        let mut specs = |id: &str| bounds(cx, &format!("plans-specs-{id}")).unwrap().top();
        assert!((specs("starter") - specs("pro")).abs() <= px(1.) && (specs("pro") - specs("max")).abs() <= px(1.), "the specs start on one line");
    }
}

const SIZES: [&str; 3] = ["starter", "pro", "max"];

/// Measure from the window, since a whole grid can move with its buttons still aligned.
#[gpui::test]
fn plans_stay_in_place_as_sales_change(cx: &mut TestAppContext) {
    for (width, height, yearly) in [(1280., 1000., false), (1000., 900., false), (900., 2100., false), (900., 2100., true)] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.cloud(Cloud::signed_out());
        let (workspace, _page, cx) = open(cx, stand_in.clone());
        cx.simulate_resize(size(px(width), px(height)));
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
        cx.run_until_parked();
        if yearly {
            click(cx, "plans-yearly");
        }
        let positions = |cx: &mut VisualTestContext| {
            let columns = SIZES.map(|id| {
                let button = ["buy", "waitlist"].into_iter().find_map(|kind| bounds(cx, &format!("plans-{kind}-{id}"))).unwrap();
                (button.origin, bounds(cx, &format!("plans-specs-{id}")).unwrap().origin)
            });
            (bounds(cx, "plans-sizes").unwrap().origin, columns, bounds(cx, "plans-licence").unwrap().origin)
        };
        let baseline = positions(cx);
        assert!(shown(cx, "plans-buy-max"));
        for (state, cloud, selector) in [
            ("paused", Cloud { paused: true, ..Cloud::signed_out() }, "plans-not-on-sale"),
            ("sold out", Cloud { sold_out: Some("max"), ..Cloud::signed_out() }, "plans-sold-out"),
            ("one granted", Cloud { paused: true, granted: Some("starter"), ..Cloud::signed_in(Vec::new(), Licence::None) }, "plans-buy-starter"),
        ] {
            stand_in.cloud(cloud);
            workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
            cx.run_until_parked();
            assert!(shown(cx, selector) && shown(cx, "plans-waitlist-max"), "{state}");
            assert_eq!(positions(cx), baseline, "{state} at {width}px, yearly {yearly}");
        }
    }
}

/// Each column's action area from the top of the sizes: the row above its button (top, height),
/// the button's row (top, height), and where its specs start. Checked the same in every column,
/// with each size's button (where it has one) filling its row, so all of them sit on one line.
fn action_rows(cx: &mut VisualTestContext, state: &str) -> [Pixels; 5] {
    let top = bounds(cx, "plans-sizes").unwrap().top();
    let rows = SIZES.map(|id| {
        let above = bounds(cx, &format!("plans-above-{id}")).unwrap_or_else(|| panic!("{state}: {id} keeps the row above its button"));
        let action = bounds(cx, &format!("plans-action-{id}")).unwrap_or_else(|| panic!("{state}: {id}'s button row"));
        let specs = bounds(cx, &format!("plans-specs-{id}")).unwrap();
        if let Some(button) = ["buy", "waitlist", "switch", "current"].into_iter().find_map(|kind| bounds(cx, &format!("plans-{kind}-{id}"))) {
            assert!((button.top() - action.top()).abs() <= px(1.) && (button.size.height - action.size.height).abs() <= px(1.), "{state}: {id}'s button fills its row");
        }
        [above.top() - top, above.size.height, action.top() - top, action.size.height, specs.top() - top]
    });
    for column in &rows[1..] {
        assert!(rows[0].iter().zip(column).all(|(a, b)| (*a - *b).abs() <= px(1.)), "{state}: every column's action area is level: {rows:?}");
    }
    rows[0]
}

fn same(cx: &mut VisualTestContext, state: &str, first: [Pixels; 5]) {
    let now = action_rows(cx, state);
    assert!(first.iter().zip(&now).all(|(a, b)| (*a - *b).abs() <= px(1.)), "{state}: nothing moved from where it was ({first:?}, now {now:?})");
}

/// The buttons stay on one line and nothing under them moves whatever mix of sizes is on sale:
/// all on sale, Yearly, one sold out, a grant's one on sale beside two not on sale yet (one of
/// them joined), all paused, the account full, and changing a sandbox's plan (its own, one to
/// switch to, one that isn't on sale).
#[gpui::test]
fn plans_keep_every_columns_button_on_one_line_whatever_is_on_sale(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rented = || vec![Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z")];
    stand_in.cloud(Cloud::signed_in(rented(), Licence::Included));
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    let refresh = |cx: &mut VisualTestContext, cloud: Cloud| {
        stand_in.cloud(cloud);
        workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
        cx.run_until_parked();
    };
    assert!(SIZES.iter().all(|id| shown(cx, &format!("plans-buy-{id}")) && shown(cx, &format!("plans-count-{id}"))));
    let first = action_rows(cx, "all on sale");

    click(cx, "plans-yearly");
    same(cx, "yearly", first);
    click(cx, "plans-monthly");
    same(cx, "monthly again", first);

    let mut cloud = Cloud::signed_in(rented(), Licence::Included);
    cloud.sold_out = Some("max");
    refresh(cx, cloud);
    assert!(shown(cx, "plans-sold-out") && shown(cx, "plans-waitlist-max") && shown(cx, "plans-buy-pro"));
    same(cx, "one sold out", first);

    // (As the owner saw it: a grant's size on sale, the other two not on sale yet.)
    let mut cloud = Cloud::signed_in(rented(), Licence::Included);
    cloud.paused = true;
    cloud.granted = Some("starter");
    refresh(cx, cloud);
    assert!(shown(cx, "plans-buy-starter") && shown(cx, "plans-count-starter") && shown(cx, "plans-waitlist-pro") && shown(cx, "plans-waitlist-max"));
    same(cx, "a grant's size on sale", first);
    click(cx, "plans-waitlist-pro");
    assert!(shown(cx, "plans-waitlisted-pro"));
    same(cx, "one joined", first);

    let mut cloud = Cloud::signed_in(rented(), Licence::Included);
    cloud.paused = true;
    refresh(cx, cloud);
    assert!(shown(cx, "plans-not-on-sale") && shown(cx, "plans-waitlist-starter"));
    same(cx, "all paused", first);

    let mut cloud = Cloud::signed_in(rented(), Licence::Included);
    cloud.sandbox_limit = Some(1);
    refresh(cx, cloud);
    assert!(shown(cx, "plans-full"));
    same(cx, "full", first);

    refresh(cx, Cloud::signed_in(rented(), Licence::Included));
    to_settings(cx);
    click(cx, "settings-computer-key_sb_ci-runner");
    click(cx, "sandbox-change-plan");
    assert!(shown(cx, "plans-current-pro") && shown(cx, "plans-switch-starter") && shown(cx, "plans-switch-max"));
    same(cx, "changing a plan", first);
    let mut cloud = Cloud::signed_in(rented(), Licence::Included);
    cloud.sold_out = Some("max");
    refresh(cx, cloud);
    assert!(shown(cx, "plans-switch-starter") && !shown(cx, "plans-switch-max"));
    same(cx, "changing a plan, one not on sale", first);
}

/// The licence on its own says where it stands: Get Work Licence while it's on sale, "Not on
/// sale right now" while it isn't (also when a grant has a sandbox on sale), never a bare price;
/// and it isn't offered to someone who has it.
#[gpui::test]
fn the_licence_row_says_whether_it_is_on_sale(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(Vec::new(), Licence::None));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    let refresh = |cx: &mut VisualTestContext, cloud: Cloud| {
        stand_in.cloud(cloud);
        workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
        cx.run_until_parked();
    };
    assert!(shown(cx, "plans-licence") && shown(cx, "plans-licence-get") && !shown(cx, "plans-licence-off-sale"), "on sale");
    click(cx, "plans-licence-get");
    assert_eq!(stand_in.cloud_now().unwrap().holds, vec!["licence".to_owned()], "its checkout");
    assert_eq!(sheet(&page, cx), Some("paying"));
    click(cx, "plans-paying-cancel");

    for granted in [None, Some("starter")] {
        let mut cloud = Cloud::signed_in(Vec::new(), Licence::None);
        cloud.paused = true;
        cloud.granted = granted;
        refresh(cx, cloud);
        assert!(shown(cx, "plans-licence") && shown(cx, "plans-licence-off-sale") && !shown(cx, "plans-licence-get"), "not on sale (granted {granted:?})");
        let row = bounds(cx, "plans-licence").unwrap();
        assert!(row.contains(&bounds(cx, "plans-licence-off-sale").unwrap().center()), "said in its own row");
    }

    let mut cloud = Cloud::signed_out();
    cloud.paused = true;
    refresh(cx, cloud);
    assert!(shown(cx, "plans-licence-off-sale") && !shown(cx, "plans-licence-get"), "signed out, not on sale");
    refresh(cx, Cloud::signed_out());
    assert!(shown(cx, "plans-licence-get") && !shown(cx, "plans-licence-off-sale"), "signed out, on sale");

    refresh(cx, Cloud::signed_in(Vec::new(), Licence::Own));
    assert!(!shown(cx, "plans-licence") && !shown(cx, "plans-licence-off-sale"), "held: not offered");
}

/// Sandboxes and the work licence each have a switch, and Plans, Settings and the sidebar draw each
/// by its own: neither, one or both on sale, signed out and in. With only the licence on sale it
/// comes first and can be bought, and every size takes a name for when it's back.
#[gpui::test]
fn sandboxes_and_the_licence_are_each_sold_by_their_own_switch(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let cloud = |signed_in: bool, sandboxes: bool, licence: bool| Cloud {
        paused: !sandboxes,
        licence_sold: Some(licence),
        ..if signed_in { Cloud::signed_in(Vec::new(), Licence::None) } else { Cloud::signed_out() }
    };
    stand_in.cloud(cloud(true, true, true));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    for signed_in in [false, true] {
        for (sandboxes, licence) in [(false, false), (false, true), (true, false), (true, true)] {
            let now = format!("signed in {signed_in}, sandboxes {sandboxes}, licence {licence}");
            stand_in.cloud(cloud(signed_in, sandboxes, licence));
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.account().clone().update(cx, |account, cx| account.refresh(cx));
                workspace.show_in_computers("plans", window, cx);
            });
            cx.run_until_parked();
            for size in SIZES {
                assert_eq!(shown(cx, &format!("plans-buy-{size}")), sandboxes, "{now}");
                assert_eq!(shown(cx, &format!("plans-waitlist-{size}")), !sandboxes, "{now}");
            }
            assert_eq!(shown(cx, "plans-not-on-sale"), !sandboxes, "{now}");
            assert_eq!((shown(cx, "plans-licence-get"), shown(cx, "plans-licence-off-sale")), (licence, !licence), "{now}");
            let above = bounds(cx, "plans-licence").unwrap().bottom() < bounds(cx, "plans-sizes").unwrap().top();
            assert_eq!(above, licence && !sandboxes, "{now}: what's on sale comes first");

            workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/account", window, cx));
            cx.run_until_parked();
            assert_eq!(shown(cx, "account-see-plans"), sandboxes || licence, "{now}");
            // The sidebar's card is about sandboxes alone.
            cx.dispatch_action(kuvo::area::ShowBots);
            cx.run_until_parked();
            assert_eq!(shown(cx, "promo-card"), sandboxes, "{now}");
        }
    }
    // Bought while sandboxes aren't on sale; and by its own switch, not from a page gone stale.
    stand_in.cloud(cloud(true, false, true));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.account().clone().update(cx, |account, cx| account.refresh(cx));
        workspace.show_in_computers("plans", window, cx);
    });
    cx.run_until_parked();
    click(cx, "plans-licence-get");
    assert_eq!(sheet(&page, cx), Some("paying"));
    assert_eq!(stand_in.cloud_now().unwrap().holds, vec!["licence".to_owned()]);
    assert!(!shown(cx, "checkout-spot"), "nothing of it runs out");
}

/// A bigger plan can be picked only while there's room and sandboxes are on sale; a smaller one
/// always. What can't be picked says why, and one refused as it's picked keeps its plan.
#[gpui::test]
fn a_smaller_plan_can_always_be_picked_and_a_bigger_one_needs_room(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rented = || Cloud::signed_in(vec![Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z")], Licence::Included);
    stand_in.cloud(rented());
    let (workspace, _page, cx) = open(cx, stand_in.clone());
    let show = |cx: &mut VisualTestContext, cloud: Cloud| {
        stand_in.cloud(cloud);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.account().clone().update(cx, |account, cx| account.refresh(cx));
            workspace.show_in_computers("plans:sub_ci-runner", window, cx);
        });
        cx.run_until_parked();
    };
    show(cx, rented());
    assert!(shown(cx, "plans-switch-starter") && shown(cx, "plans-switch-max"));
    assert!(shown(cx, "plans-summary-Pick its new plan. It keeps its sessions, bots and files."));
    assert!(shown(cx, "plans-change-licence-If you switch to Small, your plan’s work licence ends on 28 December 2026."), "Small doesn't include the licence that comes with Medium");

    // The last room went after the page was read.
    stand_in.cloud(Cloud { sold_out: Some("max"), ..rented() });
    click(cx, "plans-switch-max");
    assert!(stand_in.cloud_now().unwrap().changed.is_empty(), "refused");
    assert!(shown(cx, "plans-problem") && shown(cx, "plans-current-pro"));

    show(cx, Cloud { sold_out: Some("max"), ..rented() });
    assert!(shown(cx, "plans-switch-starter") && !shown(cx, "plans-switch-max"));
    assert!(shown(cx, "plans-summary-There isn’t room for a bigger plan right now. You can still pick a smaller one."));

    show(cx, Cloud { paused: true, ..rented() });
    assert!(shown(cx, "plans-switch-starter") && !shown(cx, "plans-switch-max"));
    assert!(shown(cx, "plans-summary-Bigger plans aren’t on sale right now. You can still pick a smaller one."));
    click(cx, "plans-switch-starter");
    assert_eq!(stand_in.cloud_now().unwrap().changed, vec![("sub_ci-runner".to_owned(), "starter".to_owned())]);
}

/// Medium being paid for, its spot as `reservation` says.
/// Checkout under way for one Medium, on an account that rents `sandboxes`.
fn paying_beside<'a>(cx: &'a mut TestAppContext, sandboxes: Vec<Sandbox>) -> (StandIn, Entity<Workspace>, Entity<ComputersView>, &'a mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(sandboxes, Licence::None));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans", cx);
    click(cx, "plans-buy-pro");
    assert_eq!(sheet(&page, cx), Some("paying"));
    (stand_in, workspace, page, cx)
}

fn paying<'a>(cx: &'a mut TestAppContext, reservation: Option<(&'static str, Option<u32>, bool)>) -> (StandIn, Entity<ComputersView>, &'a mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { reservation, ..Cloud::signed_in(Vec::new(), Licence::None) });
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("plans", window, cx));
    cx.run_until_parked();
    click(cx, "plans-buy-pro");
    assert_eq!(sheet(&page, cx), Some("paying"));
    (stand_in, page, cx)
}

fn spot(stand_in: &StandIn, change: impl FnOnce(&mut Cloud)) {
    let mut cloud = stand_in.cloud_now().unwrap();
    change(&mut cloud);
    stand_in.cloud(cloud);
}

fn pass(cx: &mut VisualTestContext, seconds: u64) {
    cx.executor().advance_clock(std::time::Duration::from_secs(seconds));
    cx.run_until_parked();
}

/// The five minutes a sandbox is reserved count down where the person waits, by the service's time;
/// at the end it's said what holds then, and paying late still brings the sandbox.
#[gpui::test]
fn a_reservation_counts_down_ends_and_can_still_be_paid(cx: &mut TestAppContext) {
    let (stand_in, page, cx) = paying(cx, Some(("held", Some(300), true)));
    assert!(shown(cx, "checkout-time-5:00"));
    pass(cx, 48);
    assert!(shown(cx, "checkout-time-4:12"));
    pass(cx, 192);
    assert!(shown(cx, "checkout-last-1:00"), "the last minute stands out");
    // The computer slept: the service's time holds as soon as it's read.
    spot(&stand_in, |cloud| cloud.reservation = Some(("held", Some(20), true)));
    check_payment(&page, cx);
    assert!(shown(cx, "checkout-last-0:20"));
    // At its end how it stands is read at once.
    spot(&stand_in, |cloud| cloud.reservation = Some(("ended", None, true)));
    pass(cx, 20);
    assert!(shown(cx, "checkout-spot-There’s still room. Pay in your browser and the sandbox is yours."));
    assert!(shown(cx, "plans-paying-again") && shown(cx, "plans-paying-cancel"), "it can still be paid");
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    assert!(shown(cx, "plans-paying-Payment received"));
}

/// Sold out once the reservation ended: it's said, whoever paid still gets theirs, and the one
/// button joins the waitlist and lets this checkout go.
#[gpui::test]
fn a_spot_taken_after_the_reservation_offers_to_say_when_its_back(cx: &mut TestAppContext) {
    let (stand_in, page, cx) = paying(cx, Some(("held", Some(2), true)));
    spot(&stand_in, |cloud| cloud.reservation = Some(("ended", None, false)));
    pass(cx, 2);
    assert!(shown(cx, "plans-paying-Someone else took the last spot"));
    assert!(!shown(cx, "plans-paying-again"), "it isn't offered for payment again");
    click(cx, "plans-paying-tell");
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.waitlisted, now.released), (vec!["pro".to_owned()], vec!["hold_1".to_owned()]));
    assert_eq!(sheet(&page, cx), None);
}

/// Nothing reserved is said as that, with no time, and never stops the payment. A service from
/// before reservations says nothing of one, and nor does Kuvo.
#[gpui::test]
fn a_checkout_with_nothing_reserved_can_be_paid(cx: &mut TestAppContext) {
    let (stand_in, page, cx) = paying(cx, Some(("none", None, true)));
    assert!(shown(cx, "checkout-spot") && shown(cx, "plans-paying-again") && !shown(cx, "checkout-time-5:00"));
    spot(&stand_in, |cloud| cloud.reservation = None);
    check_payment(&page, cx);
    assert!(!shown(cx, "checkout-spot") && shown(cx, "plans-paying-Finish checkout in your browser"));
    stand_in.checkout_becomes("paid");
    check_payment(&page, cx);
    assert!(shown(cx, "plans-paying-Payment received"));
}

/// Offline while it's paid: said, with the time still counting and nothing claimed about payment;
/// at the end the room isn't known, so nothing is said of it. Heard again, it goes on.
#[gpui::test]
fn a_reservation_goes_on_while_payment_cant_be_checked(cx: &mut TestAppContext) {
    let (stand_in, page, cx) = paying(cx, Some(("held", Some(10), true)));
    spot(&stand_in, |cloud| cloud.refuse_state = true);
    pass(cx, 4);
    check_payment(&page, cx);
    assert!(shown(cx, "checkout-unheard") && shown(cx, "checkout-last-0:06"));
    pass(cx, 6);
    assert!(shown(cx, "checkout-spot-You can still pay in your browser.") && shown(cx, "plans-paying-again"));
    spot(&stand_in, |cloud| {
        cloud.refuse_state = false;
        cloud.checkout = "paid";
    });
    check_payment(&page, cx);
    assert!(shown(cx, "plans-paying-Payment received") && !shown(cx, "checkout-unheard"));
}

/// Cancel and quitting each give the spot back at once; a checkout already paid isn't let go.
#[gpui::test]
fn cancel_and_quitting_give_the_spot_back(cx: &mut TestAppContext) {
    let (stand_in, page, cx) = paying(cx, Some(("held", Some(300), true)));
    click(cx, "plans-paying-cancel");
    assert_eq!(stand_in.cloud_now().unwrap().released, vec!["hold_1".to_owned()]);
    let left_open = bounds(cx, "plans-left-open").expect("its page in the browser can still be paid");
    assert!(left_open.size.height < px(90.) && left_open.size.width > px(400.), "its words have their room: {left_open:?}");
    click(cx, "plans-buy-pro");
    assert_eq!(sheet(&page, cx), Some("paying"));
    assert!(!shown(cx, "plans-left-open"));
    // (The app's own quitting. The test's `quit` frees this window's context first.)
    TestAppContext::update(cx, |cx| cx.shutdown());
    assert_eq!(stand_in.cloud_now().unwrap().released, vec!["hold_1".to_owned(), "hold_2".to_owned()]);
}

fn builders() -> Vec<Sandbox> {
    let builder = |name: &str| Sandbox::new(name, "pro", "monthly", "ready", "2026-12-28T00:00:00.000Z").with("builder-1");
    vec![builder("builder-1"), builder("builder-2"), builder("builder-3")]
}

fn show(workspace: &Entity<Workspace>, page: &str, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.account().clone().update(cx, |account, cx| account.refresh(cx));
        workspace.show_in_computers(page, window, cx);
    });
    cx.run_until_parked();
}

/// Three bought in one checkout: cancelling one says the others go on and cancels only that one.
/// It then says until when it works, and offers neither Cancel nor Change Plan.
#[gpui::test]
fn cancelling_one_of_several_leaves_the_others(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(builders(), Licence::Included));
    let (_, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-key_sb_builder-2");
    click(cx, "computer-menu");
    click(cx, "menu-item-Cancel Sandbox…");
    let (title, message, _) = page.read_with(cx, |page, _| page.confirm_words()).expect("asked first");
    assert_eq!(title, "Cancel builder-2?");
    assert_eq!(message, "It keeps working until 28 December 2026, then it and everything on it are deleted. The 2 other sandboxes billed with it go on.");
    click(cx, "computers-confirm-go");
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.cancelled_alone, now.cancelled), (vec!["sb_builder-2".to_owned()], Vec::<String>::new()));

    let said = |cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.said("sandbox-plan")).map(|(_, words)| words).unwrap_or_default();
    assert!(said(cx).starts_with("Works until 28 December 2026, and isn’t renewed"), "{}", said(cx));
    assert!(!shown(cx, "computer-menu") && !shown(cx, "sandbox-change-plan"));
    click(cx, "settings-computer-key_sb_builder-1");
    assert!(said(cx).starts_with("Renews 28 December 2026"));
    assert!(shown(cx, "computer-menu") && shown(cx, "sandbox-change-plan"));
    // The last one that goes on takes its subscription along.
    for name in ["builder-1", "builder-3"] {
        click(cx, &format!("settings-computer-key_sb_{name}"));
        click(cx, "computer-menu");
        click(cx, "menu-item-Cancel Sandbox…");
        click(cx, "computers-confirm-go");
    }
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.cancelled_alone, now.cancelled), (["builder-2", "builder-1", "builder-3"].map(|name| format!("sb_{name}")).to_vec(), vec!["sub_builder-1".to_owned()]));
}

/// The button that leaves the sandbox alone is named for that, and it and Escape cancel nothing.
#[gpui::test]
fn the_question_about_cancelling_says_which_button_keeps_the_sandbox(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(builders(), Licence::Included));
    let (_, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-key_sb_builder-2");
    for escape in [false, true] {
        click(cx, "computer-menu");
        click(cx, "menu-item-Cancel Sandbox…");
        let go = page.read_with(cx, |page, _| page.confirm_words()).map(|(.., go)| go);
        assert_eq!((page.read_with(cx, |page, _| page.confirm_keep()), go.as_deref()), ("Keep Sandbox", Some("Cancel Sandbox")));
        if escape {
            cx.simulate_keystrokes("escape");
        } else {
            click(cx, "computers-confirm-cancel");
        }
        let now = stand_in.cloud_now().unwrap();
        assert!(page.read_with(cx, |page, _| page.confirm_words()).is_none() && now.cancelled_alone.is_empty() && now.cancelled.is_empty());
    }
}

/// Confirmed after the list changed under the question: nothing is sent, and that's said.
#[gpui::test]
fn a_cancellation_that_cant_be_sent_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(builders(), Licence::Included));
    let (_, page, cx) = open(cx, stand_in.clone());
    to_settings(cx);
    click(cx, "settings-computer-key_sb_builder-2");
    click(cx, "computer-menu");
    click(cx, "menu-item-Cancel Sandbox…");
    let mut elsewhere = builders();
    elsewhere[1].ends = true;
    stand_in.cloud(Cloud::signed_in(elsewhere, Licence::Included));
    page.update(cx, |_, cx| cx.emit(kuvo::computers::ComputersEvent::ReadAgain));
    cx.run_until_parked();
    click(cx, "computers-confirm-go");
    let now = stand_in.cloud_now().unwrap();
    assert!(now.cancelled_alone.is_empty() && now.cancelled.is_empty());
    assert!(page.read_with(cx, |page, _| page.said("manage-problem")).is_some_and(|(_, said)| said.contains("nothing was cancelled just now")));
}

/// A change of plan is for every sandbox billed together that goes on: each is named, and each
/// size says what they cost together.
#[gpui::test]
fn changing_the_plan_of_several_names_them_and_their_whole_price(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut rented = builders();
    rented[0].ends = true;
    stand_in.cloud(Cloud::signed_in(builders(), Licence::Included));
    let (workspace, _, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans:sub_builder-1", cx);
    assert!(shown(cx, "plans-together-builder-1, builder-2 and builder-3 are billed together, so their plan changes together."));
    assert!(shown(cx, "plans-summary-Pick their new plan. They keep their sessions, bots and files."));
    assert!(shown(cx, "plans-total-starter-monthly-3") && shown(cx, "plans-total-pro-monthly-3") && shown(cx, "plans-total-max-monthly-3"));
    // One of them cancelled: it keeps its plan, and isn't part of it.
    stand_in.cloud(Cloud::signed_in(rented, Licence::Included));
    show(&workspace, "plans:sub_builder-1", cx);
    assert!(shown(cx, "plans-together-builder-2 and builder-3 are billed together, so their plan changes together."));
    assert!(shown(cx, "plans-total-max-monthly-2") && !shown(cx, "plans-total-max-monthly-3"));
    click(cx, "plans-switch-max");
    assert_eq!(stand_in.cloud_now().unwrap().changed, vec![("sub_builder-1".to_owned(), "max".to_owned())]);
}

/// What a change of plan is for can't be read: no size is offered, as nobody could say what's charged.
/// Trying again shows them all, and says who it's for.
#[gpui::test]
fn no_plan_is_offered_while_what_it_changes_isnt_known(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { refuse_billing: true, ..Cloud::signed_in(builders(), Licence::Included) });
    let (workspace, _, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans:sub_builder-1", cx);
    assert!(!shown(cx, "plans-sizes") && !shown(cx, "plans-switch-max") && !shown(cx, "plans-switch-starter"));
    assert!(shown(cx, "plans-change-unread"));
    stand_in.cloud(Cloud::signed_in(builders(), Licence::Included));
    click(cx, "plans-change-unread-retry");
    assert!(!shown(cx, "plans-change-unread") && shown(cx, "plans-switch-max"));
    assert!(shown(cx, "plans-together-builder-1, builder-2 and builder-3 are billed together, so their plan changes together."));
}

/// A bigger plan needs only the room it adds: where the service says there's room it can be picked,
/// though a new one of that size is sold out; and not where it says there isn't.
#[gpui::test]
fn a_bigger_plan_is_offered_by_the_room_it_adds(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let changes = |max: &str| Cloud {
        sold_out: Some("max"),
        changes: Some(serde_json::json!({ "starter": "room", "pro": "room", "max": max })),
        ..Cloud::signed_in(vec![Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z")], Licence::Included)
    };
    stand_in.cloud(changes("room"));
    let (workspace, _, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans:sub_ci-runner", cx);
    assert!(shown(cx, "plans-summary-Pick its new plan. It keeps its sessions, bots and files."));
    click(cx, "plans-switch-max");
    assert_eq!(stand_in.cloud_now().unwrap().changed, vec![("sub_ci-runner".to_owned(), "max".to_owned())]);
    for (why, words) in [("sold_out", "There isn’t room for a bigger plan right now. You can still pick a smaller one."), ("sales_paused", "Bigger plans aren’t on sale right now. You can still pick a smaller one.")] {
        stand_in.cloud(changes(why));
        show(&workspace, "plans:sub_ci-runner", cx);
        assert!(!shown(cx, "plans-switch-max") && shown(cx, "plans-switch-starter") && shown(cx, &format!("plans-summary-{words}")), "{why}");
    }
}

/// Its own size billed the other way is a change too, said with when it starts and is charged. What a
/// change waiting for the renewal comes to isn't offered again, and what it has now is the way back.
#[gpui::test]
fn only_the_billing_of_a_plan_can_be_changed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let rented = |pending: (Option<&'static str>, Option<&'static str>)| {
        let sandbox = Sandbox::new("ci-runner", "pro", "monthly", "ready", "2027-01-14T00:00:00.000Z").changing(pending.0, pending.1);
        Cloud { sold_out: Some("pro"), ..Cloud::signed_in(vec![sandbox], Licence::Included) }
    };
    stand_in.cloud(rented((None, None)));
    let (workspace, _, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans:sub_ci-runner", cx);
    assert!(shown(cx, "plans-current-pro") && !shown(cx, "plans-sold-out"));
    let starts = "plans-summary-With yearly billing, the change starts when it renews on 14 January 2027. You’re charged then, not now.";
    assert!(!shown(cx, starts));
    click(cx, "plans-yearly");
    assert!(shown(cx, starts) && shown(cx, "plans-switch-pro-Switch to Yearly") && !shown(cx, "plans-current-pro") && !shown(cx, "plans-sold-out"));
    click(cx, "plans-switch-pro");
    let now = stand_in.cloud_now().unwrap();
    assert_eq!((now.changed, now.rebilled), (vec![("sub_ci-runner".to_owned(), "pro".to_owned())], vec!["yearly".to_owned()]));

    // Waiting for the renewal: a smaller size, or the other billing.
    let read = |cx: &mut VisualTestContext, cloud| {
        stand_in.cloud(cloud);
        show(&workspace, "plans:sub_ci-runner", cx);
        show(&workspace, "plans:sub_ci-runner", cx);
    };
    read(cx, rented((Some("starter"), None)));
    assert!(shown(cx, "plans-current-starter") && shown(cx, "plans-switch-pro-Keep Medium") && shown(cx, "plans-switch-max"));
    read(cx, rented((None, Some("yearly"))));
    assert!(shown(cx, "plans-switch-pro-Keep Medium"));
    click(cx, "plans-yearly");
    assert!(shown(cx, "plans-current-pro"));

    // Billed yearly since the account was read last: its own plan isn't offered back as a change.
    let yearly = Sandbox::new("ci-runner", "pro", "yearly", "ready", "2027-12-14T00:00:00.000Z");
    stand_in.cloud(Cloud::signed_in(vec![yearly], Licence::Included));
    show(&workspace, "plans:sub_ci-runner", cx);
    assert!(shown(cx, "plans-current-pro") && !shown(cx, "plans-switch-pro"));
}

/// The waitlist keeps one size, the last asked for: only that one says so, and the other can be
/// asked for again.
#[gpui::test]
fn the_waitlist_says_only_the_size_it_keeps(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { paused: true, ..Cloud::signed_in(Vec::new(), Licence::None) });
    let (workspace, _, cx) = open(cx, stand_in.clone());
    show(&workspace, "plans", cx);
    click(cx, "plans-waitlist-pro");
    assert!(shown(cx, "plans-waitlisted-pro"));
    click(cx, "plans-waitlist-max");
    assert!(shown(cx, "plans-waitlisted-max") && !shown(cx, "plans-waitlisted-pro") && shown(cx, "plans-waitlist-pro"));
    assert_eq!(stand_in.cloud_now().unwrap().waitlisted, vec!["pro".to_owned(), "max".to_owned()]);
}

/// Asked too often how a checkout stands, Kuvo goes on waiting and hears the payment after.
#[gpui::test]
fn a_checkout_asked_about_too_often_is_asked_again(cx: &mut TestAppContext) {
    let (stand_in, page, cx) = paying(cx, Some(("held", Some(300), true)));
    spot(&stand_in, |cloud| cloud.limited = Some(60));
    check_payment(&page, cx);
    assert!(shown(cx, "plans-paying-Finish checkout in your browser") && shown(cx, "checkout-unheard"));
    spot(&stand_in, |cloud| {
        cloud.limited = None;
        cloud.checkout = "paid";
    });
    check_payment(&page, cx);
    assert!(shown(cx, "plans-paying-Payment received"));
}

// MARK: How they heard about Kuvo

/// Half a second at a time, as the card counts its own.
fn goes_on(cx: &mut VisualTestContext, seconds: f32) {
    for _ in 0..(seconds * 2.) as usize {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
    }
}

/// Paid for a sandbox (or the licence) in a window that's in front, and what was bought is on screen.
fn just_bought<'a>(cx: &'a mut TestAppContext, first: bool, licence: bool) -> (StandIn, Entity<Workspace>, Entity<ComputersView>, &'a mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud { ask_heard: first, ..Cloud::signed_in(Vec::new(), Licence::None) });
    let (workspace, page, cx) = open(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    show(&workspace, "plans", cx);
    click(cx, if licence { "plans-licence-get" } else { "plans-buy-pro" });
    stand_in.checkout_becomes("paid");
    if licence {
        spot(&stand_in, |cloud| cloud.licence = Licence::Own);
    }
    check_payment(&page, cx);
    assert!(!shown(cx, "heard-note"));
    pass(cx, 1);
    if !licence {
        goes_on(cx, 5.);
        assert!(!shown(cx, "heard-note"), "never while the payment is still on screen");
        come(&stand_in, &page, &["Sandbox"], cx);
        assert_eq!(page_shown(&page, cx), Shown::Computer("sandbox:sb_Sandbox".into()));
    }
    (stand_in, workspace, page, cx)
}

fn heard(stand_in: &StandIn) -> Vec<(String, serde_json::Value)> {
    stand_in.cloud_now().unwrap().heard
}

fn settings_place(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).selected().map(str::to_owned)))
}

/// Asked once the new sandbox's page is up, never sooner. One press answers, it says thanks, and goes.
#[gpui::test]
fn a_first_purchase_asks_how_they_heard_once_its_page_is_up(cx: &mut TestAppContext) {
    let (stand_in, _, _, cx) = just_bought(cx, true, false);
    goes_on(cx, 1.5);
    assert!(!shown(cx, "heard-note"));
    goes_on(cx, 0.5);
    assert!(shown(cx, "heard-note"));
    let before = bounds(cx, "heard-note").unwrap();
    click(cx, "heard-youtube");
    assert_eq!(heard(&stand_in), [("hold_1".to_owned(), serde_json::json!({ "answer": "youtube" }))]);
    assert!(shown(cx, "heard-thanks"));
    assert_eq!(bounds(cx, "heard-note"), Some(before), "it stays where and as large as it was");
    click(cx, "heard-github");
    assert_eq!(heard(&stand_in).len(), 1, "answered once");
    goes_on(cx, 3.);
    assert!(!shown(cx, "heard-note"));
    goes_on(cx, 5.);
    assert!(!shown(cx, "heard-note"));
}

/// The licence shows in Kuvo Account, which opens, and that's where it's asked.
#[gpui::test]
fn a_licence_bought_opens_kuvo_account_and_asks_there(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = just_bought(cx, true, true);
    assert_eq!(settings_place(&workspace, cx).as_deref(), Some("yours/account"));
    assert!(shown(cx, "account-licence"));
    goes_on(cx, 2.);
    click(cx, "heard-friend");
    assert_eq!(heard(&stand_in), [("lic_1".to_owned(), serde_json::json!({ "answer": "friend" }))]);
}

/// Bought by someone who had bought before: the licence's page opens all the same, and nothing's asked.
#[gpui::test]
fn a_later_purchase_asks_nothing(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = just_bought(cx, false, true);
    assert_eq!(settings_place(&workspace, cx).as_deref(), Some("yours/account"));
    goes_on(cx, 10.);
    assert!(!shown(cx, "heard-note") && heard(&stand_in).is_empty());
}

/// Their own words: a field in the same place, up to 60 characters. Escape takes it back.
#[gpui::test]
fn somewhere_else_is_said_in_their_own_words(cx: &mut TestAppContext) {
    let (stand_in, _, _, cx) = just_bought(cx, true, false);
    goes_on(cx, 2.);
    let before = bounds(cx, "heard-note").unwrap();
    click(cx, "heard-other");
    assert_eq!(bounds(cx, "heard-note"), Some(before), "nothing moves as the field opens");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "heard-other") && !shown(cx, "heard-send") && heard(&stand_in).is_empty());
    click(cx, "heard-other");
    cx.simulate_input(&format!("The Changelog podcast {}", "a".repeat(60)));
    goes_on(cx, 90.);
    assert!(shown(cx, "heard-send"), "it waits while someone types");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let words = format!("The Changelog podcast {}", "a".repeat(38));
    assert_eq!(heard(&stand_in), [("hold_1".to_owned(), serde_json::json!({ "answer": "other", "words": words }))]);
    let (card, chip) = (bounds(cx, "heard-note").unwrap(), bounds(cx, "heard-other").unwrap());
    assert!(chip.right() <= card.right() && card.size == before.size, "sixty characters stay inside the card");
    goes_on(cx, 3.);
    assert!(!shown(cx, "heard-note"));
}

/// Opened and left: only that it was somewhere else counts, never the words that weren't sent.
#[gpui::test]
fn words_that_were_never_sent_arent(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = just_bought(cx, true, false);
    goes_on(cx, 2.);
    click(cx, "heard-other");
    cx.simulate_input("my employer");
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/general", window, cx));
    goes_on(cx, 0.5);
    assert!(!shown(cx, "heard-note"));
    assert_eq!(heard(&stand_in), [("hold_1".to_owned(), serde_json::json!({ "answer": "other" }))]);
}

/// Closed, left alone for a minute, or left behind on another page: it goes, and nothing is sent.
#[gpui::test]
fn whoever_doesnt_answer_is_left_alone(cx: &mut TestAppContext) {
    for way in ["close", "minute", "page"] {
        let (stand_in, workspace, _, cx) = just_bought(cx, true, false);
        goes_on(cx, 2.);
        assert!(shown(cx, "heard-note"));
        match way {
            "close" => click(cx, "heard-close"),
            "minute" => {
                // (Behind another window, or pointed at, its time stands still.)
                cx.deactivate_window();
                goes_on(cx, 90.);
                cx.update(|window, _| window.activate_window());
                cx.run_until_parked();
                let at = bounds(cx, "heard-note").unwrap().center();
                cx.simulate_mouse_move(at, None, Modifiers::default());
                goes_on(cx, 90.);
                assert!(shown(cx, "heard-note"));
                cx.simulate_mouse_move(gpui::point(px(5.), px(5.)), None, Modifiers::default());
                goes_on(cx, 59.);
                assert!(shown(cx, "heard-note"));
                goes_on(cx, 1.);
            }
            _ => {
                workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/general", window, cx));
                cx.run_until_parked();
                assert!(!shown(cx, "heard-note"), "at once");
                goes_on(cx, 0.5);
            }
        }
        assert!(!shown(cx, "heard-note"), "{way}");
        show(&workspace, "computer:sandbox:sb_Sandbox", cx);
        goes_on(cx, 5.);
        assert!(!shown(cx, "heard-note") && heard(&stand_in).is_empty(), "{way}");
    }
}

/// Elsewhere before it was bought, or a sandbox that couldn't be made: nothing's asked.
#[gpui::test]
fn nothing_is_asked_where_the_purchase_isnt_on_screen(cx: &mut TestAppContext) {
    {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.cloud(Cloud { ask_heard: true, ..Cloud::signed_in(Vec::new(), Licence::None) });
        let (workspace, page, cx) = open(cx, stand_in.clone());
        cx.update(|window, _| window.activate_window());
        show(&workspace, "plans", cx);
        click(cx, "plans-licence-get");
        stand_in.checkout_becomes("paid");
        workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("yours/general", window, cx));
        cx.run_until_parked();
        check_payment(&page, cx);
        goes_on(cx, 6.);
        assert_eq!(settings_place(&workspace, cx).as_deref(), Some("yours/general"), "nobody is pulled away");
        assert!(!shown(cx, "heard-note"));
    }
    let (stand_in, _, page, cx) = just_bought(cx, true, false);
    goes_on(cx, 2.);
    assert!(shown(cx, "heard-note"));
    spot(&stand_in, |cloud| cloud.sandboxes = vec![Sandbox::new("Sandbox", "pro", "monthly", "failed", "2027-01-14T00:00:00.000Z")]);
    come(&stand_in, &page, &[], cx);
    goes_on(cx, 0.5);
    assert!(!shown(cx, "heard-note") && heard(&stand_in).is_empty());
}
