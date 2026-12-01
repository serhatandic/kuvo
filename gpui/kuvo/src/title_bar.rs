//! The title bar: over the rail and the area's sidebar, the window's buttons and the sidebar
//! toggle, then back and forward at the end of that side (as Codex has them), a thin divider
//! after them; then the main view's title, and the side panel's button.
//! Dragging it moves the window.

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
use crate::session_menu::{ActivePopover, title_anchored_popover};
use crate::workspace::Workspace;

/// How tall it is.
pub const HEIGHT: f32 = 44.;
/// The room the window's own buttons take at its left (macOS's traffic lights; on Windows the
/// app menu's button, `crate::chrome`).
pub const LIGHTS: f32 = 76.;

pub fn render(workspace: &Workspace, edge: Option<Pixels>, compact: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let (title, beside) = workspace.title(cx);
    let in_sessions = workspace.area() == Area::Sessions && !workspace.client().gate().is_held();
    let archived = in_sessions && workspace.opened_is_archived();
    let more_menu = (in_sessions).then(|| workspace.opened().map(|session| session_more_menu(workspace, session, cx))).flatten();
    let button_size = if compact { ButtonSize::Small } else { ButtonSize::Medium };
    let icon_size = if compact { IconSize::Medium } else { IconSize::Large };
    let gap = space::S0_5;
    let divider_gap = space::S1;
    let divider_width = px(1.);
    // (Only where the page has a sidebar: Insights has none.)
    let toggle = workspace.sidebar_here(cx).then(|| buttons(
        Button::icon_only("toggle-sidebar", IconName::SidebarLeft, if workspace.sidebar_shown() { "Hide Sidebar" } else { "Show Sidebar" })
            .ghost()
            .size(button_size)
            .icon_size(icon_size)
            .track_focus(workspace.sidebar_toggle_focus().clone())
            .tooltip_keys("⌘B")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx))),
    ));
    let navigation = div().flex().flex_none().items_center().gap(gap)
        .child(buttons(
            Button::icon_only("back", IconName::ArrowLeft, "Back")
                .ghost()
                .size(button_size)
                .icon_size(icon_size)
                .tooltip_keys("⌘[")
                .disabled(!workspace.can_go_back())
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Back), cx)),
        ))
        .child(buttons(
            Button::icon_only("forward", IconName::ArrowRight, "Forward")
                .ghost()
                .size(button_size)
                .icon_size(icon_size)
                .tooltip_keys("⌘]")
                .disabled(!workspace.can_go_forward())
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Forward), cx)),
        ));
    // With the strip at its minimum, the traffic lights leave room for the toggle alone.
    let (left_navigation, right_navigation) = if compact {
        (None, Some(navigation))
    } else {
        (Some(navigation), None)
    };
    let divider = div().id("title-bar-divider").debug_selector(|| "title-bar-divider".into()).flex_none().w(divider_width).h(px(16.)).bg(c.border);
    // Back and forward end the sidebar's side, against the divider.
    let end = div().flex().flex_none().items_center().gap(divider_gap)
        .children(left_navigation)
        .child(divider);
    let panel_button = workspace.panel_here().then(|| {
        Button::icon_only("toggle-panel", IconName::PanelRight, if workspace.is_panel_open() { "Hide Panel" } else { "Show Panel" })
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
    let bot_page = if workspace.area() == Area::Bots && workspace.bot_chat().is_none() {
        workspace.area_view(Area::Bots)
            .and_then(|area| area.read(cx).page())
            .filter(|page| page.read(cx).bot().is_some())
            .cloned()
    } else {
        None
    };
    let open_bot_chat = bot_page.map(|page| {
        Button::icon_only("bot-chat", IconName::Message, "Open bot chat").ghost().tooltip("Open bot chat")
            .on_click(move |_, _, cx| page.update(cx, |page, cx| page.act(crate::bots::Act::Chat, cx)))
    });
    crate::chrome::mover(div().id("title-bar"))
        .flex()
        .flex_none()
        .items_center()
        .h(px(HEIGHT))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(divider_gap)
                .when_some(edge, |zone, edge| zone.w(edge))
                .h_full()
                // The window's buttons' room (Windows: the app menu's button in it) and the toggle,
                // together at the start (kept without the toggle, so back and forward stay at the end).
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(divider_gap)
                        .h_full()
                        .map(|start| match crate::chrome::menu_button() {
                            Some(menu) => start.child(div().flex_none().w(px(LIGHTS) - divider_gap).h_full().flex().items_center().child(menu)),
                            None => start.pl(px(LIGHTS)),
                        })
                        .children(toggle),
                )
                .when(edge.is_some(), |zone| zone.justify_between())
                .child(end),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(space::S2)
                .pl(space::S3)
                .pr(space::S3)
                .children(right_navigation)
                // The title is the bar's strongest words; where it is, quieter beside it.
                .children(bot_face.map(|face| div().debug_selector(|| "bot-chat-title".into()).flex_none().child(face)))
                .children(title.map(|title| div().debug_selector(|| "window-title".into()).min_w_0().truncate().when(in_bot_chat, |d| d.flex_none()).text_role(TextRole::WindowTitle).text_color(c.text).child(title)))
                // (Short beside a session's title; a bot's job truncates.)
                .children(beside.map(|beside| div().min_w_0().truncate().text_role(TextRole::WindowContext).text_color(c.text_faint).child(beside)))
                .when(archived, |d| d.child(div().flex_none().child(Chip::new("is-archived", "Archived"))))
                .child(div().flex_1())
                // The setup's update where the box says one (it takes the old chip's place), else
                // the old chip for a box from before it.
                .children(fleet_chip(workspace, cx))
                .children(workspace.fleet().is_none().then(|| update_chip(workspace, cx)).flatten())
                .children(more_menu)
                .children(bot_settings.map(buttons))
                .child(notifications_bell(workspace, cx))
                .children(in_sessions.then(|| workspace.conversation()).flatten().cloned().or(bot_chat).map(|view| buttons(view.read(cx).bars().clone())))
                .children(open_bot_chat.map(buttons))
                .children(panel_button.map(buttons)),
        )
        .children(crate::chrome::window_buttons(HEIGHT))
        .into_any_element()
}

/// One of your computers' notices in the bell: the coding agent it's about by its mark, its words, and its one action at a size you can hit: Update for an
/// agent's update, which runs there and says how it went; Open for the rest.
fn bell_row(notice: &crate::notifications::InKuvo, notifier: &gpui::Entity<crate::notifications::Notifier>, cx: &Context<Workspace>) -> AnyElement {
    use crate::notifications::{Act, Updating};
    let c = cx.theme().colors.clone();
    let id = notice.id.clone();
    let selector = format!("notifications-notice-{id}");
    // The agent's mark itself, on the row (no tile under it), in a slot as wide as before; a
    // notice about no agent has the info icon in the same slot, so their words line up.
    let slot = px(28.);
    let leading = match notice.service.as_deref().and_then(kuvo_ui::icon::Mark::of_service) {
        Some(mark) => {
            let selector = format!("notice-mark-{id}");
            div().debug_selector(move || selector).flex().flex_none().items_center().justify_center().size(slot).child(mark.in_tile(slot))
        }
        None => div().flex().flex_none().items_center().justify_center().size(slot).child(Icon::new(IconName::Info).size(IconSize::Nav).color(kuvo_ui::Tone::Info.color(cx))),
    };
    let (detail, trailing): (String, Option<AnyElement>) = match &notice.act {
        Act::Open => {
            let (id, notifier) = (id.clone(), notifier.clone());
            let open = Button::new(SharedString::from(format!("notice-open-{id}")), "Open").on_click(move |_, _, cx| notifier.update(cx, |notifier, cx| notifier.open_in_kuvo(&id, cx)));
            (notice.body.clone(), Some(open.into_any_element()))
        }
        Act::Update(Updating::Offered | Updating::Failed(_)) => {
            let (id, notifier) = (id.clone(), notifier.clone());
            // (One that couldn't says why, in its computer's words, and offers it again.)
            let (detail, button) = match &notice.act {
                Act::Update(Updating::Failed(why)) => (why.clone(), Button::new(SharedString::from(format!("notice-update-{id}")), "Try Again")),
                _ => (notice.body.clone(), Button::new(SharedString::from(format!("notice-update-{id}")), "Update").primary()),
            };
            let update = button.on_click(move |_, _, cx| notifier.update(cx, |notifier, cx| notifier.update_in_kuvo(&id, cx)));
            (detail, Some(update.into_any_element()))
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
                .child("Updating…");
            (notice.body.clone(), Some(busy.into_any_element()))
        }
        Act::Update(Updating::Done(version) | Updating::Current(version)) => {
            let selector = format!("notice-updated-{id}");
            let said = if matches!(notice.act, Act::Update(Updating::Current(_))) { "Up to date" } else { "Updated" };
            let done = div()
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .gap(space::S1_5)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success))
                .child(said);
            (format!("You have {version}."), Some(done.into_any_element()))
        }
        Act::Nothing => (notice.body.clone(), None),
    };
    let mut row = kuvo_ui::Notice::listed(SharedString::from(format!("notice-{id}")), kuvo_ui::Tone::Info, notice.title.clone()).detail(detail);
    row = row.leading(leading);
    if let Some(trailing) = trailing {
        row = row.trailing(trailing);
    }
    div().debug_selector(move || selector).child(row).into_any_element()
}

/// The title bar's notifications: what lasts or wants something of you (a move that failed, one
/// that went through), each a plain row with its one action. A dot on the bell while any wait;
/// each goes by itself once it's done or, if it was only news, once it's been seen.
fn notifications_bell(workspace: &Workspace, cx: &Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let c = &theme.colors;
    let open = workspace.notifications_open();
    let moves = workspace.moves().clone();
    // Your computers' news set to show in Kuvo (Settings › Notifications), after what moved.
    let notifier = cx.try_global::<crate::notifications::Shared>().map(|shared| shared.0.clone());
    let count = moves.read(cx).notice_count() + notifier.as_ref().map_or(0, |notifier| notifier.read(cx).unseen());
    let bell = Button::icon_only("notifications", IconName::Bell, "Notifications")
        .ghost()
        .size(ButtonSize::Medium)
        .icon_size(IconSize::Large)
        .selected(open)
        .tooltip("Notifications")
        .on_click(cx.listener(|this, _, _, cx| this.toggle_notifications(cx)));
    let dot = (count > 0).then(|| div().debug_selector(|| "notifications-dot".into()).absolute().top(px(4.)).right(px(4.)).child(status_dot(c.accent)));
    let trigger = OwnTrigger::new();
    let card = open.then(|| {
        let mut rows = crate::moves::MovesView::listed(&moves, cx);
        if let Some(notifier) = &notifier {
            rows.extend(notifier.read(cx).in_kuvo().iter().map(|notice| bell_row(notice, notifier, cx)));
        }
        let empty = rows.is_empty().then(|| div().px(space::S2).py(px(7.)).text_ui(TypeSize::Small).text_color(c.text_muted).child("Nothing needs you."));
        let card = div()
            .id("notifications-card")
            .debug_selector(|| "notifications-card".into())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(trigger.outside(cx.listener(|this, _, _, cx| this.close_notifications(cx))))
            .w(px(396.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(space::S3)
            .rounded(radius::POPOVER)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(theme.elevated_shadow())
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .flex()
            .flex_col()
            .gap(px(2.))
            // Its header as the Outputs popover's sections have theirs.
            .child(
                div()
                    .h(px(24.))
                    .px(space::S2)
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Notifications"))
                    .children((count > 0).then(|| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(count.to_string()))),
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
        .map(|popover| {
            let content = match popover {
                ActivePopover::Rename { view, .. } => view.clone().into_any_element(),
                ActivePopover::Delete { view, .. } => view.clone().into_any_element(),
            };
            title_anchored_popover(content)
        });
    let selected = menu_handle.is_open() || popover.is_some();
    let trigger = Button::icon_only("session-more", IconName::More, "Session actions")
        .ghost()
        .size(ButtonSize::Medium)
                .icon_size(IconSize::Large)
        .selected(selected)
        .tooltip("Session actions");
    let session_id = session.to_owned();
    let workspace_handle = cx.entity();
    let menu = PopoverMenu::new("session-menu", trigger, move |window, cx| {
        workspace_handle.update(cx, |workspace, cx| workspace.open_title_menu(&session_id, window, cx))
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

/// A press in here is its buttons', never the title bar's window move.
fn buttons(child: impl IntoElement) -> impl IntoElement {
    crate::chrome::control(div().flex_none().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(child))
}

/// The update chip's words: short, as the card's title names the computer.
pub fn chip_label(held: &crate::workspace::HeldUpdate) -> &'static str {
    if held.updating {
        "Updating…"
    } else if held.own && !held.attention && held.action.as_ref().is_some_and(|action| action.why.is_none()) {
        // This Mac's own Kuvo, waiting for your sessions here to finish.
        "Update Ready"
    } else if held.action.as_ref().is_some_and(|action| action.why.is_none()) {
        "Update Kuvo"
    } else {
        "Needs an update"
    }
}

/// While the box this window shows waits for its update: a small chip at the title bar's right, as
/// Zed shows its own update (`UpdateButton` beside the title bar's other controls), never a strip
/// that pushes the window down. It says how the update stands in a few words (a spinner while it
/// runs), and opens a card with the box's words and, where the box that lists your computers
/// offers it, Update Now (asked first where that box says to).
fn update_chip(workspace: &Workspace, cx: &Context<Workspace>) -> Option<AnyElement> {
    let held = workspace.update_chip()?;
    let c = cx.theme().colors.clone();
    let open = workspace.update_card_open();
    let label = chip_label(&held);
    let leading = if held.updating {
        spinner("update-chip-spinner", IconSize::Large, c.icon).into_any_element()
    } else {
        Icon::new(if held.attention { IconName::Warning } else { IconName::ArrowDown }).size(IconSize::Large).color(if held.attention { c.warning } else { c.icon }).into_any_element()
    };
    let chip = div()
        .id("update-chip")
        .debug_selector(|| "update-chip".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S1_5)
        .h(px(28.))
        .px(space::S2)
        .rounded(radius::PILL)
        .border_1()
        .border_color(c.border)
        .bg(if open { c.selected } else { c.surface })
        .hover(|s| s.bg(c.hover))
        .cursor_pointer()
        .text_ui(TypeSize::Small)
        .text_color(c.text)
        .child(leading)
        .child(div().debug_selector(|| "update-chip-label".into()).child(div().id("update-chip-label").child(label).map(|d| if held.updating { d.pulsing().into_any_element() } else { d.into_any_element() })))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_update_card(cx)));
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
        .p(space::S3)
        .rounded(radius::POPOVER)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(theme.elevated_shadow())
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

/// The setup’s update, with the title supplied by the box.
fn fleet_chip(workspace: &Workspace, cx: &Context<Workspace>) -> Option<AnyElement> {
    let summary = workspace.fleet_header()?.clone();
    let c = cx.theme().colors.clone();
    let open = workspace.fleet_card_open();
    let failed = summary.warning == Some(true);
    // (Grey while they get ready, blue once they're ready and as they switch, green only when
    // every one is up to date; an empty ring while the rest wait on one that's off.)
    use crate::fleet::SetupPhase;
    let phase = crate::fleet::setup_phase(&summary);
    let leading = if failed {
        Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element()
    } else {
        match phase {
            SetupPhase::Done => Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element(),
            SetupPhase::Waiting => crate::fleet::ring(c.text_muted),
            SetupPhase::Ready => kuvo_ui::small::status_dot(c.accent).into_any_element(),
            SetupPhase::Switching => spinner("fleet-chip-spinner", IconSize::Nav, c.accent).into_any_element(),
            SetupPhase::GettingReady => spinner("fleet-chip-spinner", IconSize::Nav, c.text_muted).into_any_element(),
        }
    };
    let selector = format!("fleet-chip-phase-{phase:?}");
    let leading = div().debug_selector(move || selector).flex_none().flex().items_center().child(leading);
    let chip = div()
        .id("fleet-chip")
        .debug_selector(|| "fleet-chip".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S1_5)
        .h(px(28.))
        .px(space::S2)
        .rounded(radius::PILL)
        .border_1()
        .border_color(if failed { c.warning.opacity(0.45) } else { c.border })
        .bg(if open { c.selected } else { c.surface })
        .hover(|s| s.bg(c.hover))
        .cursor_pointer()
        .text_ui(TypeSize::Small)
        .text_color(c.text)
        .child(leading)
        .child(div().debug_selector(|| "fleet-chip-label".into()).medium().child(crate::fleet::summary_words(&summary)))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_fleet_card(cx)));
    let trigger = OwnTrigger::new();
    let card = open.then(|| crate::session_menu::title_anchored_popover(fleet_card(workspace, &summary, &trigger, cx)));
    Some(div().relative().flex_none().child(trigger.around(buttons(chip))).children(card).into_any_element())
}

/// Each computer’s update progress, with Try Again only where the box says it can be fixed.
fn fleet_card(workspace: &Workspace, summary: &kuvo_box::areas::FleetUpdateSummary, trigger: &OwnTrigger, cx: &Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let c = &theme.colors;
    let rows = workspace.fleet_rows();
    let retrying = workspace.fleet_retrying().map(str::to_owned);
    let segments = rows.iter().map(|row| {
        let (fill, shade) = crate::fleet::segment(&row.standing.line);
        let color = crate::fleet::shade(shade, cx);
        let selector = format!("fleet-segment-{}-{shade:?}", row.key);
        div()
            .debug_selector(move || selector)
            .flex_1()
            .h_full()
            .rounded(radius::PILL)
            .bg(c.text.opacity(0.1))
            .child(div().h_full().w(gpui::relative(fill)).rounded(radius::PILL).bg(color))
    });
    let count = rows.len();
    let busy = retrying.is_some();
    let computer_rows = rows.iter().enumerate().map(|(ix, row)| {
        let key = row.key.clone();
        let button = row.standing.can_update.then(|| {
            let busy = retrying.as_deref() == Some(key.as_str());
            let selector = format!("fleet-card-update-{key}");
            div().debug_selector(move || selector).flex_none().child(
                Button::new(SharedString::from(format!("fleet-card-update-{key}")), "Try Again")
                    .size(ButtonSize::Small)
                    .primary()
                    .loading(busy)
                    .disabled(retrying.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| this.fleet_retry(&key, cx))),
            )
        });
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(space::S2)
            .py(space::S2)
            .when(ix + 1 < count, |d| d.border_b_1().border_color(c.border))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(row.name.clone()))
                    .child(crate::fleet::status_line(&format!("card-{}", row.key), &row.standing.line, cx)),
            )
            .children(button)
    });
    div()
        .id("fleet-card")
        .debug_selector(|| "fleet-card".into())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(trigger.outside(cx.listener(|this, _, _, cx| this.close_fleet_card(cx))))
        .w(px(420.))
        .flex()
        .flex_col()
        .gap(space::S3)
        .p(space::S4)
        .rounded(radius::POPOVER)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border_strong)
        .shadow(theme.elevated_shadow())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .child(div().debug_selector(|| "fleet-card-title".into()).text_ui(TypeSize::Body).medium().text_color(c.text).child(crate::fleet::summary_words(summary)))
                // (The box's line under it: why, in amber, only where you can fix it.)
                .children(summary.detail.as_ref().map(|words| {
                    if summary.warning == Some(true) {
                        kuvo_ui::Notice::inline("fleet-card-detail-warning", kuvo_ui::Tone::Warning, words.clone()).into_any_element()
                    } else {
                        div().debug_selector(|| "fleet-card-detail".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).child(words.clone()).into_any_element()
                    }
                })),
        )
        .when(count > 0, |d| d.child(div().w_full().h(px(6.)).flex().gap(px(4.)).children(segments)))
        // (Many computers: the list scrolls, the summary and the buttons stay.)
        .child(div().id("fleet-card-rows").max_h(px(360.)).overflow_y_scroll().flex().flex_col().children(computer_rows))
        .children(workspace.fleet_error().map(|error| kuvo_ui::Notice::said("fleet-card-error", kuvo_ui::Tone::Error, error.to_owned())))
        .child(
            div()
                .pt(space::S2)
                .border_t_1()
                .border_color(c.border)
                .flex()
                .items_center()
                .gap(space::S2)
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .child(div().debug_selector(|| "fleet-card-open".into()).child(Button::new("fleet-card-open", "Open Computers").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(|this, _, window, cx| this.fleet_open_computers(None, window, cx))))),
                ),
        )
        .into_any_element()
}
