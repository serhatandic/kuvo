//! The landing view, for a new conversation: the composer in the middle,
//! with where it starts above it: the project (or no project, a chat), picked in [`crate::start_in`].
//! The computer it runs on is the composer's Runs on, beside its model, and goes with the project.

use gpui::{AnyElement, AppContext as _, Context, IntoElement, ParentElement, Styled, Window, div, px};
use kuvo_box::models::StartIn;
use kuvo_ui::{
    Button, ButtonSize, IconName,
    menu::PopoverMenu,
    theme::space,
};

use crate::entries::COLUMN;
use crate::workspace::Workspace;

pub fn render(workspace: &Workspace, _window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let place = workspace.landing_place();
    let label = workspace.place_name(&place);
    let this = cx.entity().downgrade();
    let project_chip = PopoverMenu::button(
        "project-menu",
        Button::new("project-chip", label)
            .ghost()
            .size(ButtonSize::Small)
            .icon(if place == StartIn::Chat { IconName::Message } else { IconName::Folder })
            .icon_after(IconName::ChevronDown),
        move |window, cx| {
            let workspace = this.upgrade().expect("its window's workspace opens it");
            cx.new(|cx| crate::start_in::StartIn::new(workspace, window, cx))
        },
    );
    div()
        .relative()
        .size_full()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px(space::S6)
                // A little above the middle, where the eye rests.
                .pb(px(96.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(COLUMN))
                        .flex()
                        .flex_col()
                        .gap(space::S2)
                        .child(div().flex().items_center().gap(space::S1).ml(-space::S1).child(crate::shot_points::capture("project-chip".into(), div().child(project_chip))))
                        .child(workspace.landing().clone())
                        .children(workspace.landing().update(cx, |composer, cx| composer.sign_in_bar(cx)).map(|bar| div().w_full().pt(space::S4).child(bar))),
                ),
        )
        .into_any_element()
}
