//! A name said "plan · login" in less room than it needs: its plan is shown whole or not at all
//! (never "U…" or a lone "…"), and its login is kept, cut at its end only once it alone doesn't fit.

use gpui::{Bounds, Context, Entity, InteractiveElement as _, IntoElement, ParentElement, Pixels, Render, Styled, TestAppContext, VisualTestContext, Window, div, px, size};
use kuvo_ui::{Appearance, EndKept, Theme};

struct Host {
    width: Pixels,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            div()
                .debug_selector(|| "name".into())
                .w(self.width)
                .child(EndKept::new("Ultra · sam.reyes@studio-example.com").first_selector("name-plan").rest_selector("name-login")),
        )
        // (As wide as it says, beside others in a row: as a picker's detail is.)
        .child(div().w(px(600.)).flex().child(div().flex_shrink(1.).min_w_0().overflow_hidden().debug_selector(|| "sized".into()).child(EndKept::new("Ultra · sam@example.com").first_selector("sized-plan"))))
    }
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
}

fn at(host: &Entity<Host>, cx: &mut VisualTestContext, width: Pixels) -> (Bounds<Pixels>, Bounds<Pixels>, Bounds<Pixels>) {
    host.update(cx, |host, cx| {
        host.width = width;
        cx.notify();
    });
    cx.run_until_parked();
    (bounds(cx, "name"), bounds(cx, "name-plan"), bounds(cx, "name-login"))
}

#[gpui::test]
fn a_plan_that_doesnt_fit_is_left_out_whole_and_the_login_kept(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let (host, cx) = cx.add_window_view(|_, _| Host { width: px(600.) });
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    // With room: the plan, then its login, on one line.
    let (line, plan, login) = at(&host, cx, px(600.));
    let (plan_w, login_w) = (plan.size.width, login.size.width);
    assert!(plan.top() == line.top() && plan.right() <= login.left() + px(0.5) && (plan.left() - line.left()).abs() < px(0.5), "{plan:?} before {login:?}, from the left of {line:?}");
    // As wide as its own words: the plan stays.
    let (sized, sized_plan) = (bounds(cx, "sized"), bounds(cx, "sized-plan"));
    assert!(sized_plan.top() == sized.top() && sized_plan.left() >= sized.left() - px(0.5), "the plan is kept where it fits: {sized_plan:?} in {sized:?}");
    // Room for the login but not both: the plan is out of sight, whole, and the login whole at the left.
    let (line, plan, login) = at(&host, cx, login_w + plan_w / 2.);
    assert!(plan.top() >= line.bottom(), "the plan is left out, not cut: {plan:?} in {line:?}");
    assert!((plan.size.width - plan_w).abs() < px(0.5), "the plan is never shortened: {plan:?}");
    assert!((login.size.width - login_w).abs() < px(0.5) && (login.left() - line.left()).abs() < px(0.5), "the login is whole, from the left: {login:?} in {line:?}");
    // Less room than the login: still no plan; the login alone, cut at its end, inside.
    let (line, plan, login) = at(&host, cx, login_w / 2.);
    assert!(plan.top() >= line.bottom(), "{plan:?} in {line:?}");
    assert!(login.top() == line.top() && login.right() <= line.right() + px(0.5), "{login:?} in {line:?}");
}
