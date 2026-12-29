//! The title bar. Over the column, in its colour: the window's buttons, the column's toggle, and at
//! its end Search and +. Over the page: back and forward, a thin divider, then what's open and what
//! belongs to it. With the column dragged narrow or hidden, all of it is the page's.
//! Dragging it moves the window.

use kuvo_ui::{Raised as _, popover::ROW_SIDE};
use kuvo_ui::motion::{MotionExt as _};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, SharedString, StatefulInteractiveElement as _, Styled, div, prelude::FluentBuilder as _, px,
};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    menu::{OwnTrigger, PopoverMenu},
    small::{Chip, spinner, status_dot},
    theme::{radius, space},
};

use crate::area::{Area, Back, Forward};
use crate::session_menu::title_anchored_popover;
use crate::workspace::Workspace;
use crate::workspace::update_reads::{HERE_ROW, HereSays};

pub mod words;
use words::Words;

/// How tall it is.
pub const HEIGHT: f32 = 44.;
/// The room for macOS's traffic lights.
pub const LIGHTS: f32 = 76.;

/// The least room over the page that has a group chat's menu beside its title.
const CROWDED: Pixels = px(375.);

/// The room the window's own buttons take at the left of its top: none in full screen, where macOS
/// hides them.
pub fn lights(window: &gpui::Window) -> Pixels {
    if window.is_fullscreen() { px(0.) } else { px(LIGHTS) }
}

/// `column`: how wide the column under it is, while it shows; `narrow`: as a strip; `slides`: how far
/// it still is from its place.
pub fn render(workspace: &mut Workspace, column: Option<Pixels>, narrow: bool, slides: Option<Pixels>, window: &gpui::Window, cx: &mut Context<Workspace>) -> AnyElement {
    let viewport = window.viewport_size();
    let frame = crate::chrome::Frame::current(window, cx);
    let mac = matches!(frame, crate::chrome::Frame::Mac);
    let left = frame.left(cx);
    let c = cx.theme().colors.clone();
    let (title, beside) = workspace.title(cx);
    let up = workspace.up(cx);
    let in_sessions = workspace.area() == Area::Sessions && !workspace.client().gate().is_held();
    let archived = in_sessions && workspace.opened_is_archived();
    let more_menu = if in_sessions {
        workspace.opened().map(|session| session_more_menu(workspace, session, cx))
    } else {
        // (Its members are up here too: with the least room, its menu is on its row alone.)
        let taken = column.filter(|_| !narrow).unwrap_or_default() + if mac { px(0.) } else { crate::chrome::SLOT * 3. };
        let open = workspace.session_menu().active_popover.as_ref().is_some_and(|popover| popover.is_at_title_bar()) || workspace.session_menu().title_menu.is_open();
        workspace.session_menu_mut().title_crowded = viewport.width - taken < CROWDED && !open;
        workspace.group_chat_with_menu(cx).filter(|_| !workspace.session_menu().title_crowded).map(|chat| session_more_menu(workspace, chat, cx))
    };
    // (Hidden, the column still says on its toggle that something in it waits on you.)
    let waits = column.is_none().then(|| workspace.waits_in_column(cx)).flatten();
    let toggle = workspace.sidebar_available().then(|| {
        let words = if column.is_some() { "Hide Sidebar" } else { "Show Sidebar" };
        let button = Button::icon_only("toggle-sidebar", IconName::SidebarLeft, words)
            .ghost()
            .size(ButtonSize::Medium)
            .icon_size(IconSize::Large)
            .track_focus(workspace.sidebar_toggle_focus().clone())
            .tooltip_keys("⌘B")
            .when_some(waits, |button, unconfirmed| {
                let said = if unconfirmed { "Show Sidebar, something was waiting on you when last checked" } else { "Show Sidebar, something is waiting on you" };
                button.accessible_name(said).dot(if unconfirmed { c.warning.opacity(0.5) } else { c.warning })
            })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)));
        div().when_some(waits, |d, unconfirmed| d.debug_selector(move || if unconfirmed { "toggle-sidebar-waited".into() } else { "toggle-sidebar-waits".into() })).child(buttons(button))
    });
    let navigation = div().flex().flex_none().items_center().gap(space::S0_5)
        .child(buttons(
            Button::icon_only("back", IconName::ArrowLeft, "Back")
                .ghost()
                .size(ButtonSize::Medium)
                .icon_size(IconSize::Large)
                .tooltip_keys("⌘[")
                .disabled(!workspace.can_go_back())
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Back), cx)),
        ))
        .child(buttons(
            Button::icon_only("forward", IconName::ArrowRight, "Forward")
                .ghost()
                .size(ButtonSize::Medium)
                .icon_size(IconSize::Large)
                .tooltip_keys("⌘]")
                .disabled(!workspace.can_go_forward())
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Forward), cx)),
        ));
    let divider = kuvo_ui::Divider::vertical().selector("title-bar-divider");
    // Search and + end the column's side. Hidden, Search alone stays; in the strip they're on its top.
    let over = column.filter(|_| !narrow);
    let mut column_buttons = (workspace.sidebar_available() && !(column.is_some() && narrow))
        .then(|| workspace.column_buttons(false, cx).into_iter().map(|button| buttons(button).into_any_element()).collect::<Vec<_>>())
        .unwrap_or_default();
    if over.is_none() {
        column_buttons.truncate(1);
    }
    let panel_button = workspace.panel_here().then(|| {
        let named = if workspace.is_panel_open() { "Hide Panel" } else { "Show Panel" };
        Button::icon_only("toggle-panel", IconName::PanelRight, named)
            .accessible_name(named)
            .ghost()
            .size(ButtonSize::Medium)
            .icon_size(IconSize::Large)
            .selected(workspace.is_panel_open())
            .tooltip("⌥⌘0")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(cx)))
    });
    // A bot's conversation, titled as Sessions titles one: its face, name and job here, and its
    // settings and Outputs at the right, where a session has its menu and Outputs.
    let bot_chat = workspace.bot_chat().map(|(_, view)| view.clone());
    let in_bot_chat = bot_chat.is_some();
    let bot_face = workspace.bot_chat_face(cx);
    let bot_settings = bot_chat.is_some().then(|| {
        Button::icon_only("bot-chat-settings", IconName::Settings, "Bot Settings")
            .ghost()
            .size(ButtonSize::Medium)
            .icon_size(IconSize::Large)
            .tooltip("Bot Settings")
            .on_click(cx.listener(|this, _, window, cx| this.close_bot_chat(window, cx)))
    });
    let members = (workspace.area() == Area::Bots && !in_bot_chat && !workspace.client().gate().is_held())
        .then(|| workspace.area_view(Area::Bots)).flatten().and_then(|area| {
            let chats = area.read(cx).group_chats()?.clone();
            crate::group_chats::GroupChats::title_members(&chats, area, cx)
        });
    let (members, members_open) = members.unwrap_or_default();
    // The title is the bar's strongest words; where it is, quieter beside it.
    let words = Words {
        face: bot_face.map(|face| div().debug_selector(|| "bot-chat-title".into()).child(face).into_any_element()),
        up: up.as_ref().map_or_else(Vec::new, |up| [(false, true), (true, true), (true, false)].map(|(mark, parted)| way_up(up, mark, parted, cx)).into()),
        title: title.map(|title| div().debug_selector(|| "window-title".into()).truncate().text_role(TextRole::WindowTitle).text_color(c.text).child(title).into_any_element()),
        // (Where it leads up, that's said before it.)
        beside: beside.filter(|_| up.is_none()).map(|beside| div().debug_selector(|| "window-context".into()).truncate().text_role(TextRole::WindowContext).text_color(c.text_faint).child(beside).into_any_element()),
        after: members.into_iter().map(|members| buttons(members).into_any_element())
            .chain(archived.then(|| div().child(Chip::new("is-archived", "Archived")).into_any_element())).collect(),
        after_stays: members_open,
    };
    // (A custom Linux left group goes before the rest, the column hidden or not.)
    let start = div().flex().flex_none().items_center().h_full().map(|start| if mac {
        let lights = lights(window);
        let strip = column.filter(|_| narrow);
        match strip {
            // (Over the strip's faces, in its middle.)
            Some(strip) if lights == px(0.) => start.w(strip).justify_center().children(toggle),
            _ => start.pl(lights.max(space::S2)).children(toggle),
        }
    } else {
        start.children(left).child(crate::chrome::menu_button()).children(toggle.map(|toggle| div().flex_none().w(crate::chrome::SLOT).flex().justify_center().child(toggle)))
    });
    let strip = div().id("title-bar")
        .flex()
        .flex_none()
        .items_center()
        .h(px(HEIGHT))
        .bg(c.surface)
        .child(
            div()
                .debug_selector(|| "title-bar-column".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S1_5)
                .h_full()
                .when_some(slides, |zone, by| zone.relative().left(by))
                .child(start)
                .when_some(over, |zone, width| zone
                    .map(|zone| if mac { zone.w(width) } else { zone.min_w(width) })
                    .bg(c.sidebar)
                    .border_r_1()
                    .border_color(c.border)
                    .pr(space::S2)
                    .child(div().flex_1()))
                .child(div().flex().flex_none().items_center().gap(space::S2).children(column_buttons)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(space::S2)
                .pl(space::S2)
                .pr(space::S3)
                .child(navigation)
                .child(divider)
                .child(words)
                .children(crate::restart::button(cx).map(buttons))
                .children(fleet_chip(workspace, viewport, cx))
                .children(more_menu)
                .children(bot_settings.map(buttons))
                .child(notifications_bell(workspace, cx))
                .children(in_sessions.then(|| workspace.conversation()).flatten().cloned().or(bot_chat).map(|view| buttons(view.read(cx).bars().clone())))
                .children(panel_button.map(buttons)),
        )
        .children(frame.right(HEIGHT, cx));
    crate::chrome::Mover(strip).into_any_element()
}

/// One of your computers' notices in the bell: the coding agent it's about by its mark, its words, and its one action at a size you can hit: Update for an
/// agent's update, which runs there and says how it went; Open for the rest.
fn bell_row(notice: &crate::notifications::InKuvo, notifier: &gpui::Entity<crate::notifications::Notifier>, cx: &Context<Workspace>) -> AnyElement {
    use crate::notifications::{Act, Updating};
    let c = cx.theme().colors.clone();
    let id = notice.id.clone();
    let selector = format!("notifications-notice-{id}");
    // The agent's mark itself, on the row (no tile under it), in the icon's place and at its size;
    // a notice about no agent has the info icon there, so every row's words line up.
    let mark = notice.service.as_deref().and_then(kuvo_ui::icon::Mark::of_service);
    // Only Update All is filled, even when an older box marked an individual Update primary.
    let row_button = |id: String, title: SharedString| Button::new(SharedString::from(id), title).outlined().size(ButtonSize::Row);
    // (The box's words for its button and progress.)
    let words = &notice.words;
    let button = || words.button.clone().unwrap_or_default();
    let (detail, trailing): (String, Option<AnyElement>) = match &notice.act {
        Act::Open => {
            let (id, notifier) = (id.clone(), notifier.clone());
            let open = row_button(format!("notice-open-{id}"), button().into()).on_click(move |_, _, cx| notifier.update(cx, |notifier, cx| notifier.open_in_kuvo(&id, cx)));
            (notice.detail(), Some(open.into_any_element()))
        }
        Act::Update(Updating::Offered | Updating::Failed(_)) => {
            let (id, notifier) = (id.clone(), notifier.clone());
            // (A request from here that failed offers it again, in the box's words for that.)
            let title = match &notice.act {
                Act::Update(Updating::Failed(_)) => words.again.clone().unwrap_or_else(button),
                _ => button(),
            };
            let update = row_button(format!("notice-update-{id}"), title.into()).on_click(move |_, _, cx| notifier.update(cx, |notifier, cx| notifier.update_in_kuvo(&id, cx)));
            (notice.detail(), Some(update.into_any_element()))
        }
        Act::Update(Updating::Started) => {
            let selector = format!("notice-updating-{id}");
            let busy = div()
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(space::S1_5)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(spinner(SharedString::from(format!("notice-updating-spinner-{id}")), IconSize::Nav, c.text_muted))
                .children(words.progress.clone().or_else(|| words.busy.clone()));
            (notice.detail(), Some(busy.into_any_element()))
        }
        Act::Update(Updating::Done) => {
            // (Its title says it's updated: here only a check, with the box's word for it on hover.)
            let selector = format!("notice-updated-{id}");
            let said = words.progress.clone();
            let done = div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success))
                .when_some(said, |d, said| d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(said.clone()).build(cx)));
            (notice.detail(), Some(done.into_any_element()))
        }
        Act::Nothing => (notice.detail(), None),
    };
    let mut row = kuvo_ui::Notice::listed(SharedString::from(format!("notice-{id}")), kuvo_ui::Tone::Info, notice.title.clone()).detail(detail).at(notice.at.clone());
    // Why an update failed (or can't be asked for now) is said whole, on as many lines as it takes.
    if matches!(notice.act, Act::Update(Updating::Offered | Updating::Failed(_))) {
        row = row.wraps();
    }
    if let Some(mark) = mark {
        row = row.mark(mark);
    }
    if let Some(trailing) = trailing {
        row = row.trailing(trailing);
    }
    div().debug_selector(move || selector).child(row).into_any_element()
}

/// The title bar's notifications: what lasts or wants something of you (a move that failed, one
/// that went through, your computers' notices), each a plain row with its one action. A dot on
/// the bell while any is new; its header counts the rows. Your computers' notices stay, seen,
/// until they're over or cleared (Clear All); a move's go once seen.
fn notifications_bell(workspace: &Workspace, cx: &Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let c = &theme.colors;
    let open = workspace.notifications_open();
    let moves = workspace.moves().clone();
    // Your computers' news set to show in Kuvo (Settings › Notifications), after what moved.
    let notifier = cx.try_global::<crate::notifications::Shared>().map(|shared| shared.0.clone());
    // (The bell's dot, as the box counts what isn't seen; with what moved.)
    let new = moves.read(cx).notice_count() + notifier.as_ref().map_or(0, |notifier| notifier.read(cx).unseen());
    let bell = Button::icon_only("notifications", IconName::Bell, "Notifications")
        .ghost()
        .size(ButtonSize::Medium)
        .icon_size(IconSize::Large)
        .selected(open)
        .tooltip("Notifications")
        .on_click(cx.listener(|this, _, _, cx| this.toggle_notifications(cx)));
    let dot = (new > 0).then(|| div().debug_selector(|| "notifications-dot".into()).absolute().top(px(4.)).right(px(4.)).child(status_dot(c.accent)));
    let trigger = OwnTrigger::new();
    let card = open.then(|| {
        let mut rows = crate::moves::MovesView::listed(&moves, &|target| workspace.name_of(target, cx), cx);
        if let Some(notifier) = &notifier {
            // Update All, where the box offers it, over the rows it starts: in its words.
            if let Some(all) = notifier.read(cx).update_all() {
                let notifier = notifier.clone();
                let button = div().debug_selector(|| "notifications-update-all".into()).child(
                    Button::new("notifications-update-all", all.button.clone()).primary().size(ButtonSize::Row).on_click(move |_, _, cx| notifier.update(cx, |notifier, cx| notifier.update_all_in_kuvo(cx))),
                );
                rows.push(kuvo_ui::Notice::listed("notice-update-all", kuvo_ui::Tone::Info, all.title.clone()).icon(IconName::ArrowDown).detail(all.detail.clone()).trailing(button).into_any_element());
            }
            rows.extend(notifier.read(cx).in_kuvo().iter().map(|notice| bell_row(notice, notifier, cx)));
        }
        // (The bell's rows as the box counts them, with what moved.)
        let count = moves.read(cx).notice_count() + notifier.as_ref().map_or(0, |notifier| notifier.read(cx).bell_count());
        // Clear All: every computer's notices go, on all of them, but for what the box keeps (an
        // ask, an update still at work); none while that's all there is.
        let clear = notifier.as_ref().filter(|notifier| notifier.read(cx).clearable()).map(|notifier| {
            let notifier = notifier.clone();
            div().debug_selector(|| "notifications-clear-all".into()).child(
                Button::new("notifications-clear-all", "Clear All").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| notifier.update(cx, |notifier, cx| notifier.clear_all(cx))),
            )
        });
        use crate::notifications::BellStatus;
        let status = notifier.as_ref().map_or(BellStatus::Pending, |n| n.read(cx).bell_status());
        let empty = match status {
            BellStatus::Pending => Some(kuvo_ui::Empty::new("notifications-loading", "Loading notifications…").dense()),
            BellStatus::Unavailable => Some(kuvo_ui::Empty::new("notifications-unavailable", "This computer didn’t send its notification list.").dense()),
            BellStatus::Ready if rows.is_empty() => Some(kuvo_ui::Empty::new("notifications-none", "Nothing needs you.").dense()),
            BellStatus::Ready => None,
        };
        let card = div()
            .id("notifications-card")
            .debug_selector(|| "notifications-card".into())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(trigger.outside(cx.listener(|this, _, _, cx| this.close_notifications(cx))))
            .w(px(396.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .popover_surface(cx)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .flex()
            .flex_col()
            .gap(px(2.))
            // Its header as the Outputs popover's sections have theirs.
            .child(
                div()
                    .h(px(24.))
                    .px(ROW_SIDE)
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .child(div().debug_selector(|| "notifications-title".into()).text_ui(TypeSize::Small).medium().text_color(c.text).child("Notifications"))
                    .children((matches!(status, BellStatus::Ready) && count > 0).then(|| div().debug_selector(|| "notifications-count".into()).text_ui(TypeSize::Caption).text_color(c.text_faint).child(count.to_string())))
                    .child(div().flex_1())
                    .children(clear),
            )
            .children(empty)
            .children(rows);
        title_anchored_popover(card.into_any_element())
    });
    div().relative().flex_none().child(trigger.around(buttons(bell))).children(dot).children(card).into_any_element()
}

fn session_more_menu(workspace: &Workspace, session: &str, cx: &Context<Workspace>) -> AnyElement {
    let menu_handle = workspace.session_menu().title_menu.clone();
    let popover = workspace
        .session_menu()
        .active_popover
        .as_ref()
        .filter(|popover| popover.is_at_title_bar())
        .map(|popover| title_anchored_popover(popover.view().into_any_element()));
    let chat = crate::group_chats::reference(session).is_some();
    let says = if chat { "Group chat actions" } else { "Session actions" };
    let selected = menu_handle.is_open() || popover.is_some();
    let trigger = Button::icon_only("session-more", IconName::More, "Session actions")
        .when(chat, |button| button.accessible_name(says))
        .ghost()
        .size(ButtonSize::Medium)
                .icon_size(IconSize::Large)
        .selected(selected)
        .tooltip(says);
    let session_id = session.to_owned();
    let workspace_handle = cx.entity();
    let menu = PopoverMenu::new("session-menu", trigger, move |window, cx| {
        workspace_handle.update(cx, |workspace, cx| if chat {
            workspace.open_group_chat_menu(&session_id, crate::session_menu::PopoverAnchor::TitleBar, window, cx)
        } else {
            workspace.open_title_menu(&session_id, window, cx)
        })
    })
    .with_handle(menu_handle)
    .align_right();
    div()
        .relative()
        .flex_none()
        .child(buttons(menu))
        .children(popover)
        .into_any_element()
}

/// Where a page belongs, before its title, and the way up to it: by its name, or by its area's `mark`
/// where the title needs the room, `parted` from it by a chevron while there's room for that too.
fn way_up(up: &crate::workspace::Up, mark: bool, parted: bool, cx: &Context<Workspace>) -> AnyElement {
    let button = match mark {
        true => Button::icon_only("window-up", up.area.icon(), up.name.clone()),
        false => Button::new("window-up", up.name.clone()).quiet().label_max_w(px(160.)).label_size(TypeSize::Small),
    };
    let said = format!("Go to {}", up.name);
    let button = button.ghost().size(ButtonSize::Small).hanging().accessible_name(said.clone()).tooltip(said)
        .when(up.front, |button| button.tooltip_keys(up.area.keys()))
        .on_click(cx.listener(|this, _, window, cx| this.go_up(window, cx)));
    // (Its wash starts clear of the divider; its own room parts it from the chevron.)
    div().flex().items_center().pl(space::S1)
        .child(crate::shot_points::capture("window-up".into(), div().debug_selector(|| "window-up".into()).child(buttons(button))))
        .children(parted.then(kuvo_ui::OpensMark::new))
        .into_any_element()
}

/// A press in here is its buttons', never the title bar's window move.
fn buttons(child: impl IntoElement) -> impl IntoElement {
    crate::chrome::control(div().flex_none().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(child))
}

/// The title bar's update button (H1, #5283): an icon button like its neighbours, with nothing to
/// read in the bar: a lone spinner while an update runs, a mark only where it wants you; the box's
/// title as its tooltip, the rest in the menu it opens.
fn update_button(id: &'static str, mark: AnyElement, how: String, wants_you: bool, open: bool, title: String, cx: &Context<Workspace>) -> Button {
    let c = cx.theme().colors.clone();
    let how = format!("{id}-{how}");
    // (Its mark found as `{id}-{how}`; no tooltip while its menu is open.)
    let mark = div().debug_selector(move || how).flex().items_center().justify_center().child(mark);
    Button::mark_only(id, mark, if open { String::new() } else { title })
        .ghost()
        .size(ButtonSize::Medium)
        .selected(open)
        .when(wants_you, |button| button.dot(c.accent))
}

/// While the box this window shows waits for its update: the update button at the title bar's
/// right (`update_button`), beside the title bar's other controls, never a strip that pushes the window down. A spinner while it runs; a warning where it couldn't
/// or has waited long; else the arrow, with a dot where it offers Update Now. It opens a card with
/// the box's words and, where the box that lists your computers offers it, Update Now (asked first
/// where that box says to).
fn update_chip(workspace: &Workspace, cx: &Context<Workspace>) -> Option<AnyElement> {
    let held = workspace.update_chip()?;
    let c = cx.theme().colors.clone();
    let open = workspace.update_card_open();
    let (mark, how) = if held.updating {
        (spinner("update-chip-spinner", IconSize::Large, c.icon).into_any_element(), "spinner")
    } else if held.attention {
        (Icon::new(IconName::Warning).size(IconSize::Large).color(c.warning).into_any_element(), "warning")
    } else {
        (Icon::new(IconName::ArrowDown).size(IconSize::Large).color(if open { c.icon_on } else { c.icon }).into_any_element(), "offered")
    };
    let offered = !held.updating && !held.attention && held.action.as_ref().is_some_and(|action| action.why.is_none());
    let chip = update_button("update-chip", mark, how.into(), offered, open, held.title.clone(), cx).on_click(cx.listener(|this, _, _, cx| this.toggle_update_card(cx)));
    let trigger = OwnTrigger::new();
    let card = open.then(|| crate::session_menu::title_anchored_popover(update_card(workspace, &held, &trigger, cx)));
    Some(div().relative().flex_none().child(trigger.around(buttons(chip))).children(card).into_any_element())
}

/// The update chip's card: the box's words, then Update Now where it's offered (its confirm asked
/// in its place first), or why it can't be done now.
fn update_card(workspace: &Workspace, held: &crate::workspace::HeldUpdate, trigger: &OwnTrigger, cx: &Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let c = &theme.colors;
    let confirm = workspace.update_card_confirming().then(|| held.action.as_ref().and_then(|action| action.confirm.clone())).flatten();
    let sending = workspace.update_card_sending();
    let (title, words) = match &confirm {
        Some(confirm) => (confirm.title.clone(), confirm.message.clone()),
        None => (held.title.clone(), held.detail.clone()),
    };
    let why = held.action.as_ref().and_then(|action| action.why.clone());
    let buttons_row = match (&confirm, &held.action) {
        (Some(confirm), _) => Some(
            div()
                .flex()
                .justify_end()
                .gap(space::S2)
                .pt(space::S1)
                .child(Button::new("update-cancel", "Cancel").size(ButtonSize::Small).disabled(sending).on_click(cx.listener(|this, _, _, cx| this.close_update_card(cx))))
                .child(Button::new("update-confirm", confirm.label.clone()).primary().size(ButtonSize::Small).loading(sending).on_click(cx.listener(|this, _, _, cx| this.update_now(true, cx))))
                .into_any_element(),
        ),
        (None, Some(action)) if action.why.is_none() => Some(
            div()
                .flex()
                .justify_end()
                .pt(space::S1)
                .child(Button::new("update-now", action.label.clone()).primary().size(ButtonSize::Small).loading(sending).on_click(cx.listener(|this, _, _, cx| this.update_now(false, cx))))
                .into_any_element(),
        ),
        _ => None,
    };
    div()
        .id("update-card")
        .debug_selector(|| "update-card".into())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(trigger.outside(cx.listener(|this, _, _, cx| this.close_update_card(cx))))
        .w(px(300.))
        .flex()
        .flex_col()
        .gap(space::S2)
        .popover_content(cx)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(if held.updating && confirm.is_none() {
                    spinner("update-card-spinner", IconSize::Nav, c.icon).into_any_element()
                } else {
                    Icon::new(IconName::Computer).color(c.icon).into_any_element()
                })
                .child(div().debug_selector(|| "update-card-title".into()).min_w_0().text_ui(TypeSize::Small).medium().text_color(c.text).child(title).map(|d| if held.updating && confirm.is_none() { d.id("update-card-label").pulsing().into_any_element() } else { d.into_any_element() })),
        )
        .children((!words.is_empty()).then(|| div().debug_selector(|| "update-card-words".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(words)))
        .children(why.filter(|_| confirm.is_none()).map(|why| div().debug_selector(|| "update-card-why".into()).text_ui(TypeSize::Caption).text_color(c.text_faint).child(why)))
        .children(workspace.update_card_error().map(|error| kuvo_ui::Notice::said("update-card-error", kuvo_ui::Tone::Error, error.to_owned())))
        .children(buttons_row)
        .into_any_element()
}

/// Completion follows this conversation. Other computers keep their own marks.
fn fleet_chip(workspace: &mut Workspace, viewport: gpui::Size<Pixels>, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    use kuvo_box::update_menu::Mark;
    let Some(menu) = workspace.updates_menu(cx) else {
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        return workspace.fleet().is_none().then(|| update_chip(workspace, cx)).flatten();
    };
    let open = workspace.fleet_card_open();
    if menu.heading.mark == Mark::Current && !workspace.fleet().is_some_and(|summary| summary.shown == Some(true) || summary.warning == Some(true)) {
        if open {
            workspace.close_fleet_card(cx);
        }
        return None;
    }
    let c = cx.theme().colors.clone();
    let phase = workspace.fleet_header().and_then(crate::fleet::setup_phase).unwrap_or(crate::fleet::SetupPhase::GettingReady);
    let (mark, how) = match menu.heading.mark {
        Mark::Failed => (Icon::new(IconName::Warning).size(IconSize::Large).color(c.warning).into_any_element(), "warning"),
        Mark::Current => (Icon::new(IconName::Check).size(IconSize::Large).color(c.success).into_any_element(), "check"),
        Mark::Away | Mark::Behind | Mark::Checking => (Icon::new(IconName::Clock).size(IconSize::Large).color(c.icon).into_any_element(), "waiting"),
        Mark::Prepared => (Icon::new(IconName::Download).size(IconSize::Large).color(c.icon).into_any_element(), "restart"),
        Mark::Preparing | Mark::Switching => (spinner("fleet-chip-spinner", IconSize::Large, c.icon).into_any_element(), "spinner"),
    };
    let selector = format!("fleet-chip-phase-{phase:?}");
    let mark = div().debug_selector(move || selector).child(mark).into_any_element();
    let chip = update_button("fleet-chip", mark, how.into(), false, open, menu.heading.title.clone(), cx).on_click(cx.listener(|this, _, _, cx| this.toggle_fleet_card(cx)));
    let trigger = OwnTrigger::new();
    let card = open.then(|| crate::session_menu::title_anchored_popover(fleet_card(workspace, &menu, &trigger, viewport, cx)));
    Some(div().relative().flex_none().child(trigger.around(buttons(chip))).children(card).into_any_element())
}

fn fleet_card(workspace: &Workspace, menu: &crate::workspace::update_reads::Menu, trigger: &OwnTrigger, viewport: gpui::Size<Pixels>, cx: &Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let c = &theme.colors;
    let rows = &menu.rows;
    let retrying = workspace.fleet_retrying().map(str::to_owned);
    let busy = retrying.is_some();

    let mut checklist: Vec<AnyElement> = Vec::new();
    let mut here = menu.here.as_ref();
    for row in rows {
        let line = &row.standing.line;
        let off = line.phase == Some(crate::fleet::Phase::Off);
        let wants_you = line.tone == crate::fleet::Tone::Warning;
        // (At the right, the box's few words for it; all of it on resting there.)
        let state = crate::fleet::brief_words(line);
        let full = crate::fleet::words(line);
        let fewer = state != full;
        let state_color = if wants_you { c.warning_text } else if off { c.text_faint } else { c.text_muted };
        let long = row.name.chars().count() + state.chars().count() > ROW_FITS;
        let more = !wants_you && (fewer || full.chars().count() > CUT_FROM);
        let rests = match (long, more) {
            (true, true) => Some(format!("{}: {full}", row.name)),
            (true, false) => Some(row.name.clone()),
            (false, true) => Some(full),
            (false, false) => None,
        };
        let selector = format!("fleet-row-{}", row.key);
        let unknown = (state == "Version unknown").then(|| format!("fleet-version-unknown-{}", row.key));
        checklist.push(
            div()
                .id(SharedString::from(format!("fleet-row-{}", row.key)))
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(space::S2)
                .min_h(space::S8).py(space::S1)
                .px(ROW_SIDE)
                .rounded(radius::NAV)
                .text_ui(TypeSize::Small)
                .child(div().w(IconSize::Nav.pixels()).flex_none().flex().justify_center().child(crate::fleet::checklist_mark(&row.key, line, cx)))
                .children(unknown.map(|id| div().absolute().debug_selector(move || id)))
                // (One line each: the state keeps its width, and a long name is cut.)
                .child({
                    let selector = format!("fleet-name-card-{}", row.key);
                    div().debug_selector(move || selector).flex_1().min_w_0().truncate().text_color(if off { c.text_muted } else { c.text }).child(row.name.clone())
                })
                .child({
                    let selector = format!("fleet-line-card-{}", row.key);
                    div().debug_selector(move || selector).flex_none().max_w(space::S10 * 4.75).truncate().text_ui(TypeSize::Caption).text_color(state_color).child(state)
                })
                // (On resting there, what's cut: its name, and all its words where fewer are shown.)
                .when_some(rests, |d, words| d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx)))
                .into_any_element(),
        );
        // The reason, only under the one that needs you; Try Again beside it where the box offers it.
        let button = row.standing.can_update.then(|| {
            let key = row.key.clone();
            let loading = retrying.as_deref() == Some(key.as_str());
            let selector = format!("fleet-card-update-{key}");
            div().debug_selector(move || selector).flex_none().child(
                Button::new(SharedString::from(format!("fleet-card-update-{key}")), "Try Again")
                    .size(ButtonSize::Small)
                    .loading(loading)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.fleet_retry(&key, cx))),
            )
        });
        if row.key == HERE_ROW {
            checklist.extend(here.take().and_then(|here| here_ways(here, busy, cx)));
            continue;
        }
        // (The heading says it where it's about the app.)
        if (wants_you && !(row.key == "app" && menu.heading.of_app)) || button.is_some() {
            let selector = format!("fleet-why-{}", row.key);
            checklist.push(
                div()
                    .debug_selector(move || selector)
                    .flex()
                    .items_start()
                    .gap(space::S2)
                    .pl(ROW_SIDE + IconSize::Nav.pixels() + space::S2)
                    .pr(ROW_SIDE)
                    .pb(space::S2)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .child(div().flex_1().min_w_0().pt(space::S0_5).when(wants_you, |d| d.child(crate::fleet::words(line))))
                    .children(button)
                    .into_any_element(),
            );
        }
    }
    // When the local switch times out, its retry follows the list so no row moves.
    checklist.extend(here.and_then(|here| here_ways(here, busy, cx)));
    // Nor as the open app's new version comes to wait for its restart.
    if menu.here.is_none() && crate::restart::waits(cx) {
        let restart = Button::new("fleet-app-restart", "Restart to Update").primary().icon(IconName::Refresh).size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
            this.close_fleet_card(cx);
            crate::home::ask_to_restart(cx);
        }));
        checklist.push(div().debug_selector(|| "fleet-app-restart".into()).flex().justify_end().px(ROW_SIDE).pt(space::S1).pb(space::S2).child(restart).into_any_element());
    }
    let in_full = menu.heading.of_app && menu.heading.mark == kuvo_box::update_menu::Mark::Failed;
    let divider = || kuvo_ui::Divider::popover().my(space::S1);
    let middle = div().id("fleet-card-rows").min_h_0().max_h(space::S8 * 12.).overflow_y_scroll().flex().flex_col()
        .child(div().flex_none().flex().flex_col().children(checklist));
    div()
        .id("fleet-card")
        .debug_selector(|| "fleet-card".into())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(trigger.outside(cx.listener(|this, _, _, cx| this.close_fleet_card(cx))))
        .w(px(340.).min(viewport.width - space::S4))
        .max_h(viewport.height - space::S10 - space::S6)
        .flex()
        .flex_col()
        .popover_surface(cx)
        .child(
            div()
                .pt(ROW_SIDE)
                .px(ROW_SIDE)
                .pb(space::S1_5)
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .child(div().debug_selector(|| "fleet-card-title".into()).text_ui(TypeSize::Small).medium().text_color(c.text).truncate().child(menu.heading.title.clone()))
                // Reserve the second line before a longer explanation arrives.
                // (Why the app isn't updated is said in full: what helps is at its end.)
                .child(div().min_h(TypeSize::Caption.line_height() * 2.).flex_none().children(menu.heading.detail.clone().map(|words| {
                    div().debug_selector(|| "fleet-card-detail".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).when(!in_full, |d| d.line_clamp(2)).child(words)
                })))
                .id("fleet-heading")
                .when(menu.heading.title.chars().count() > ROW_FITS || menu.heading.detail.as_ref().is_some_and(|s| !in_full && s.chars().count() > ROW_FITS * 2), |d| {
                    let words = [Some(menu.heading.title.clone()), menu.heading.detail.clone()].into_iter().flatten().collect::<Vec<_>>().join("\n");
                    d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx))
                }),
        )
        .child(divider())
        .child(middle)
        .children(workspace.fleet_error().map(|error| div().px(ROW_SIDE).py(space::S1).child(kuvo_ui::Notice::said("fleet-card-error", kuvo_ui::Tone::Error, error.to_owned()))))
        .child(divider())
        .when(!menu.can_check.is_empty() || menu.can_check_app || menu.app_looks || workspace.fleet_checking(), |d| {
            let asking = workspace.fleet_checking() || menu.app_looks;
            d.child(quiet_row("fleet-card-check", IconName::Refresh, if asking { "Checking…" } else { "Check Now" }, cx).disabled(busy || asking).on_click(cx.listener(|this, _, _, cx| this.fleet_check_now(cx))))
        })
        .child(quiet_row("fleet-card-open", IconName::Computer, "Open in Settings", cx).disabled(busy).on_click(cx.listener(|this, _, window, cx| this.fleet_open_computers(None, window, cx))))
        .into_any_element()
}

/// Under this computer's row: why its Kuvo couldn't start, and the one way on, at the right.
fn here_ways(here: &HereSays, busy: bool, cx: &Context<Workspace>) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    let (why, button) = match here {
        HereSays::Stands(stands) => (
            stands.why(),
            Button::new("fleet-here-start", stands.button()?).primary().on_click(cx.listener(|this, _, window, cx| this.start_this_kuvo(window, cx))),
        ),
        HereSays::NoAnswer => (None, Button::new("fleet-here-again", "Try Again").on_click(cx.listener(|this, _, _, cx| this.ask_updates_again(cx)))),
    };
    Some(
        div()
            .debug_selector(|| "fleet-here-ways".into())
            .flex()
            .flex_col()
            .children(why.map(|why| {
                div()
                    .debug_selector(|| "fleet-here-why".into())
                    .pl(ROW_SIDE + IconSize::Nav.pixels() + space::S2)
                    .pr(ROW_SIDE)
                    .pb(space::S2)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .child(why)
            }))
            .child(div().flex().justify_end().px(ROW_SIDE).pt(space::S1).pb(space::S2).child(button.size(ButtonSize::Small).disabled(busy)))
            .into_any_element(),
    )
}

/// A computer's state words longer than this may be cut at the row's right.
const CUT_FROM: usize = 26;

/// The characters of a computer's name and its state that surely fit on one line of the card.
const ROW_FITS: usize = 40;

/// A quiet row at the menu's foot: its icon and words, a button you can tab to and press.
fn quiet_row(id: &'static str, icon: IconName, words: &'static str, cx: &Context<Workspace>) -> Button {
    let c = cx.theme().colors.clone();
    Button::new(id, words).icon(icon).icon_color(c.text_faint).ghost().quiet().full_width().align_start().size(ButtonSize::Medium)
}
