//! The round + and what it makes: a session, a bot, a group chat, a project from a folder, and the
//! bots of another app brought over. Each is an action of the window, so the + works wherever it is.

use gpui::{AnyElement, AppContext as _, InteractiveElement as _, IntoElement as _, ParentElement as _, actions, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_ui::{
    Button, ButtonSize, IconName, IconSize,
    menu::{Menu, MenuEntry, PopoverMenu},
};

use crate::{NewSession, OpenFolder};

actions!(kuvo, [NewBot, NewGroupChat, BringBotsOver]);

/// `reached`: the bots are read, so a group chat can be made of them. `plain`: without its circle, as
/// the narrow column has it.
pub fn button(client: &BoxClient, reached: bool, plain: bool) -> AnyElement {
    let held = client.gate().is_held();
    let (chats, imports) = (client.advertises(kuvo_box::group_chats::FEATURE), client.imports_bots());
    let button = Button::icon_only("new-menu", IconName::Plus, "New").map(|button| if plain { button.ghost().size(ButtonSize::Row) } else { button.soft().pill().icon_size(IconSize::Round) }).tooltip("New").disabled(held);
    if held {
        return div().debug_selector(|| "new-menu".into()).child(button).into_any_element();
    }
    let menu = PopoverMenu::button("new-menu-popover", button, move |_, cx| {
        cx.new(|cx| {
            let mut menu = Menu::new(cx).width(px(240.))
                .entry(MenuEntry::new("New Session").icon(IconName::Compose).shortcut("⌘N").on_select(|window, cx| window.dispatch_action(Box::new(NewSession), cx)))
                .entry(MenuEntry::new("New Bot").icon(IconName::Bots).on_select(|window, cx| window.dispatch_action(Box::new(NewBot), cx)));
            if chats {
                menu = menu.entry(MenuEntry::new("New Group Chat").icon(IconName::Message).disabled(!reached).on_select(|window, cx| window.dispatch_action(Box::new(NewGroupChat), cx)));
            }
            menu = menu.separator()
                .entry(MenuEntry::new("New Project…").icon(IconName::Folder).shortcut("⌘O").on_select(|window, cx| window.dispatch_action(Box::new(OpenFolder), cx)));
            if imports {
                menu = menu.entry(MenuEntry::new("Bring Your Bots Over…").icon(IconName::Download).on_select(|window, cx| window.dispatch_action(Box::new(BringBotsOver), cx)));
            }
            menu
        })
    }).map(|menu| if plain { menu } else { menu.align_right() });
    crate::shot_points::capture("new-menu".into(), div().debug_selector(|| "new-menu".into()).child(menu)).into_any_element()
}
