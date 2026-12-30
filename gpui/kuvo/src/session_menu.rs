//! A session's actions menu (Draft B), inline rename popover, and delete confirmation popover.
//!
//! What's offered and every word come from the box (`GET kuvo/sessions/<id>/actions`,
//! `kuvo_box::session_actions`): this module only adds platform conventions ("…" when asking,
//! a separator before destructive actions, keyboard shortcut hints `⌘R` / `⌘⌫` / `⇧⌘⌫`) and
//! skips action IDs this client doesn't have a control for.
//!
//! A group chat has the same menu and popovers (`GET kuvo/group_chats/<id>/actions`). Where a
//! session's ID is asked for here, it goes by its row's key.

use kuvo_ui::Raised as _;
use std::{cell::Cell, collections::HashMap, rc::Rc};

use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, MouseButton,
    ParentElement, Render, Styled, Subscription, Task, WeakEntity, Window, actions, div,
    px,
};
use kuvo_box::accounts::Confirm;
use kuvo_box::session_actions::Actions;
use kuvo_box::{BoxClient, Listing};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, IconName, StyledType, TextField, TextFieldEvent, TypeSize,
    anchor::{Placement, Popover},
    menu::{Menu, MenuEntry, MenuItem, PopoverMenuHandle},
    theme::space,
};

use crate::group_chats;
use crate::workspace::Workspace;

actions!(session_menu, [RenameSession, ArchiveSession, DeleteSession]);

/// Keyboard shortcuts for the session open or walked in Sessions.
/// Ignored while a text field has focus so typing in the composer or search never triggers them.
pub fn bind_keys(cx: &mut App) {
    let context = format!("Workspace && !{}", kuvo_ui::text_field::CONTEXT);
    let context = Some(context.as_str());
    cx.bind_keys([
        KeyBinding::new("cmd-r", RenameSession, context),
        KeyBinding::new("cmd-backspace", ArchiveSession, context),
        KeyBinding::new("cmd-shift-backspace", DeleteSession, context),
    ]);
}

/// Who says what a row's menu offers: its own computer, or this one's box for one that sleeps
/// (`from`: that computer), which isn't woken for a menu.
pub(crate) struct Offers {
    pub client: BoxClient,
    pub from: Option<String>,
}

/// What `of`, a session or a group chat, offers now.
pub(crate) fn read_actions(offers: &Offers, of: &str) -> kuvo_box::Result<Actions> {
    let client = &offers.client;
    match (group_chats::reference(of), &offers.from) {
        (Some(chat), _) => client.group_chat_actions(&chat),
        (None, Some(from)) => client.session_actions_from(of, from),
        (None, None) => client.session_actions(of),
    }
}

fn rename(client: &BoxClient, of: &str, name: &str) -> kuvo_box::Result<()> {
    group_chats::reference(of).map_or_else(|| client.rename_session(of, name).map(|_| ()), |chat| client.rename_group_chat(&chat, name))
}

fn delete(client: &BoxClient, of: &str, confirm: &Confirm) -> Result<(), Ended> {
    group_chats::reference(of).map_or_else(|| client.delete_session(of, Some(confirm)), |chat| client.delete_group_chat(&chat))
        .map_err(|error| if confirm.seen.is_some() && error.status() == Some(409) {
            live_confirm(client.clone(), of).map_or_else(Ended::Failed, Ended::Asks)
        } else { Ended::Failed(error.to_string()) })
}

/// Where a session's popover (Rename or Delete confirm) anchors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopoverAnchor {
    Row(String),
    TitleBar,
}

/// Extracts the session ID from a sidebar row key (`session-*:<id>`, `found:<id>`, `needs:<id>`);
/// a group chat goes by its key.
pub(crate) fn session_from_row_key(key: &str) -> Option<&str> {
    if group_chats::reference(key).is_some() {
        return Some(key);
    }
    let (prefix, id) = key.split_once(':')?;
    (prefix.starts_with("session-") || prefix == "found" || prefix == "needs").then_some(id)
}

/// Cached `GET kuvo/sessions/<id>/actions` state for a sidebar row.
/// Keeps previously fetched actions visible while stale or refreshing so hover buttons never flicker.
#[derive(Clone, Debug, Default)]
pub struct RowActions {
    pub actions: Option<Actions>,
    pub fetching: Option<u64>,
    pub stale: bool,
    pub failed: bool,
}

/// An active Rename or Delete confirm popover.
pub enum ActivePopover {
    Rename {
        session: String,
        anchor: PopoverAnchor,
        view: Entity<RenamePopover>,
    },
    Delete {
        session: String,
        anchor: PopoverAnchor,
        view: Entity<ConfirmDeletePopover>,
    },
}

impl ActivePopover {
    pub fn session(&self) -> &str {
        match self {
            Self::Rename { session, .. } | Self::Delete { session, .. } => session,
        }
    }

    pub fn anchor(&self) -> &PopoverAnchor {
        match self {
            Self::Rename { anchor, .. } | Self::Delete { anchor, .. } => anchor,
        }
    }

    pub(crate) fn view(&self) -> gpui::AnyView {
        match self {
            Self::Rename { view, .. } => view.clone().into(),
            Self::Delete { view, .. } => view.clone().into(),
        }
    }

    pub(crate) fn is_at_row(&self, row_key: &str) -> bool {
        matches!(self.anchor(), PopoverAnchor::Row(key) if key == row_key)
    }

    pub(crate) fn is_at_title_bar(&self) -> bool {
        matches!(self.anchor(), PopoverAnchor::TitleBar)
    }
}

#[derive(Clone)]
pub struct ActionError {
    pub words: String,
    pub(crate) failed_reads: Vec<crate::read_all::Asked>,
}

impl From<String> for ActionError {
    fn from(words: String) -> Self {
        Self { words, failed_reads: Vec::new() }
    }
}

/// State owned by [`Workspace`] for session menus, hover buttons, and popovers.
#[derive(Default)]
pub struct SessionMenu {
    pub hovered_row: Option<String>,
    pub row_menus: HashMap<String, PopoverMenuHandle>,
    pub row_actions: HashMap<String, RowActions>,
    pub actions_epoch: u64,
    pub title_menu: PopoverMenuHandle,
    /// Whether the title bar has no room for a group chat's menu.
    pub(crate) title_crowded: bool,
    pub active_popover: Option<ActivePopover>,
    pub action_error: Option<ActionError>,
    /// Those being deleted once their computer is up: never asked twice.
    pub(crate) deleting: std::collections::HashSet<String>,
    /// What each row says while its computer is woken for what was picked in its menu.
    pub(crate) waking: HashMap<String, String>,
    /// A newer shortcut supersedes the lookup, never an action already sent.
    pub(crate) shortcut_read: Option<Task<()>>,
    pub action_tasks: Vec<Task<()>>,
}

impl SessionMenu {
    pub(crate) fn row_menu_handle(&mut self, key: &str) -> PopoverMenuHandle {
        self.row_menus.entry(key.to_owned()).or_default().clone()
    }

    pub fn cached_actions(&self, session: &str) -> Option<&Actions> {
        self.row_actions.get(session).and_then(|entry| entry.actions.as_ref())
    }

    pub(crate) fn cache_actions(&mut self, session: &str, actions: Actions) {
        self.row_actions.insert(
            session.to_owned(),
            RowActions {
                actions: Some(actions),
                fetching: None,
                stale: false,
                failed: false,
            },
        );
    }

    pub fn begin_fetch(&mut self, session: &str) -> u64 {
        self.actions_epoch = self.actions_epoch.wrapping_add(1);
        let seq = self.actions_epoch;
        let entry = self.row_actions.entry(session.to_owned()).or_default();
        entry.fetching = Some(seq);
        entry.stale = false;
        entry.failed = false;
        seq
    }

    pub fn finish_fetch(&mut self, session: &str, seq: u64, result: kuvo_box::Result<Actions>) -> bool {
        let Some(entry) = self.row_actions.get_mut(session) else {
            return false;
        };
        if entry.fetching != Some(seq) {
            return false;
        }
        entry.fetching = None;
        match result {
            Ok(actions) => {
                entry.actions = Some(actions);
                entry.stale = false;
                entry.failed = false;
            }
            Err(_) => {
                entry.actions = None;
                entry.stale = false;
                entry.failed = true;
            }
        }
        true
    }

    pub fn invalidate_session(&mut self, session: &str) {
        if let Some(entry) = self.row_actions.get_mut(session) {
            entry.stale = true;
            entry.failed = false;
            entry.fetching = None;
        }
    }

    pub(crate) fn remove_actions(&mut self, session: &str) {
        self.row_actions.remove(session);
    }

    pub(crate) fn clear_actions(&mut self) {
        self.actions_epoch = self.actions_epoch.wrapping_add(1);
        self.row_actions.clear();
    }

    pub(crate) fn mark_changed_actions(&mut self, previous: &Listing, current: &Listing) {
        // A confirmation belongs to the computer that supplied it, even when
        // another computer takes over the same row while the question is open.
        // (A group chat isn't in this list: it goes with its row.)
        if let Some(popover) = self.active_popover.as_ref().filter(|popover| group_chats::reference(popover.session()).is_none()) {
            let id = popover.session();
            let was = previous.computer_of(id);
            let now = current.computer_of(id);
            if !current.sessions().contains_key(id) {
                self.active_popover = None;
            } else if was.map(|on| &on.id) != now.map(|on| &on.id) {
                self.active_popover = None;
                self.action_error = Some("This conversation changed computers. Try again.".to_owned().into());
            } else if let Some(on) = now.filter(|on| !on.manages()) {
                self.active_popover = None;
                self.action_error = Some(unavailable(on).into());
            }
        }
        self.row_actions.retain(|id, _| {
            group_chats::reference(id).is_none() && current.sessions().contains_key(id) && previous.computer_of(id) == current.computer_of(id)
        });
        for (id, entry) in &mut self.row_actions {
            if previous.facts(id) != current.facts(id) {
                entry.stale = true;
                entry.failed = false;
                entry.fetching = None;
            }
        }
    }
}

pub(crate) fn unavailable(on: &kuvo_box::sessions::OnComputer) -> String {
    if on.away {
        format!("{} isn’t answering.", on.name)
    } else {
        format!("You can’t change this conversation on {} right now.", on.name)
    }
}

/// The computer whose actions the menu shows, and whether to offer Move to…
/// alongside them (the chat's row).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuOptions {
    pub elsewhere: bool,
    pub owner: Option<String>,
}

impl From<bool> for MenuOptions {
    fn from(chat: bool) -> Self {
        Self { elsewhere: chat, owner: None }
    }
}

/// Builds text-only [`MenuItem`]s from the box's [`Actions`] in the box's order.
pub fn build_menu_items(
    actions: &Actions,
    session_id: String,
    anchor: PopoverAnchor,
    workspace: WeakEntity<Workspace>,
    options: impl Into<MenuOptions>,
) -> Vec<MenuItem> {
    let options = options.into();
    let mut items = Vec::new();
    if let Some(held) = &actions.held {
        items.push(MenuItem::Header(held.clone().into()));
    }
    let held = actions.held.is_some();
    let mut lined = false;
    let mut any_above = options.elsewhere;
    if options.elsewhere {
        let (workspace, session, anchor) = (workspace.clone(), session_id.clone(), anchor.clone());
        let owner = options.owner.clone();
        items.push(MenuItem::Entry(MenuEntry::new("Move to…").disabled(held).on_select(move |window, cx| {
            workspace.update(cx, |workspace, cx| {
                if workspace.check_action_owner(&session, owner.as_deref(), cx) {
                    workspace.move_chat_menu(&session, &anchor, window, cx);
                }
            }).ok();
        })));
    }
    for action in &actions.actions {
        let supported = matches!(
            action.id.as_str(),
            "pin" | "unpin" | "rename" | "move" | "archive" | "unarchive" | "delete"
        );
        if !supported {
            continue;
        }
        if action.destructive && any_above && !lined {
            items.push(MenuItem::Separator);
            lined = true;
        }
        let asks = action.confirm.is_some() || matches!(action.id.as_str(), "rename" | "delete");
        let label = if asks {
            format!("{}…", action.label)
        } else {
            action.label.clone()
        };
        let mut entry = MenuEntry::new(label).disabled(held);
        // (Under its pin, which has one.)
        if let Some(icon) = icon_for(&action.id).filter(|_| group_chats::reference(&session_id).is_some()) {
            entry = entry.icon(icon);
        }
        if action.destructive {
            entry = entry.destructive();
        }
        if let Some(keys) = shortcut_for(&action.id) {
            entry = entry.shortcut(keys);
        }
        if !held {
            let owner = options.owner.clone();
            let id = action.id.clone();
            let session = session_id.clone();
            let anchor = anchor.clone();
            let confirm = action.confirm.clone();
            let workspace = workspace.clone();
            entry = entry.on_select(move |window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        if !workspace.check_action_owner(&session, owner.as_deref(), cx) { return; }
                        match id.as_str() {
                            "pin" => workspace.pin_session(&session, true, cx),
                            "unpin" => workspace.pin_session(&session, false, cx),
                            "archive" => workspace.archive_session(&session, true, window, cx),
                            "unarchive" => workspace.archive_session(&session, false, window, cx),
                            "rename" => workspace.start_rename(&session, anchor.clone(), window, cx),
                            // Into one of its computer's projects, the conversation and all.
                            "move" => workspace.move_to_project_menu(&session, &anchor, window, cx),
                            "delete" => workspace.run_delete_action(
                                &session,
                                confirm.clone(),
                                anchor.clone(),
                                window,
                                cx,
                            ),
                            _ => {}
                        }
                    })
                    .ok();
            });
        }
        items.push(MenuItem::Entry(entry));
        any_above = true;
    }
    if items.is_empty() {
        items.push(MenuItem::Empty("No actions available.".into()));
    }
    items
}

fn icon_for(id: &str) -> Option<IconName> {
    match id {
        "rename" => Some(IconName::Pencil),
        "delete" => Some(IconName::Trash),
        _ => None,
    }
}

fn shortcut_for(id: &str) -> Option<&'static str> {
    match id {
        "rename" => Some("⌘R"),
        "archive" | "unarchive" => Some("⌘⌫"),
        "delete" => Some("⇧⌘⌫"),
        _ => None,
    }
}

/// What the window itself offers over the computer's actions: a group chat's pin.
pub(crate) type Above = Rc<dyn Fn(&mut App) -> Vec<MenuItem>>;

fn under(above: Option<&Above>, items: Vec<MenuItem>, cx: &mut App) -> Vec<MenuItem> {
    let mut all = above.map(|above| above(cx)).unwrap_or_default();
    if !all.is_empty() {
        all.push(MenuItem::Separator);
    }
    all.extend(items);
    all
}

fn width(above: Option<&Above>) -> gpui::Pixels {
    if above.is_some() { px(220.) } else { px(208.) }
}

/// Builds a [`Menu`] immediately from already-fetched actions.
pub(crate) fn menu_from_actions(
    result: kuvo_box::Result<Actions>,
    session_id: String,
    anchor: PopoverAnchor,
    workspace: WeakEntity<Workspace>,
    options: MenuOptions,
    above: Option<Above>,
    cx: &mut App,
) -> Entity<Menu> {
    let items = match result {
        Ok(actions) => build_menu_items(&actions, session_id, anchor, workspace, options),
        Err(error) => vec![MenuItem::Failed(error.to_string().into())],
    };
    let items = under(above.as_ref(), items, cx);
    cx.new(|cx| {
        let mut menu = Menu::new(cx).width(width(above.as_ref()));
        menu.set_items(items, cx);
        menu
    })
}

/// Loads the computer's actions in place while the menu is open.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_actions_menu(
    offers: Offers,
    session_id: String,
    anchor: PopoverAnchor,
    workspace: WeakEntity<Workspace>,
    options: MenuOptions,
    above: Option<Above>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Menu> {
    let loading = under(above.as_ref(), vec![MenuItem::Loading("Loading…".into())], cx);
    let menu = cx.new(|cx| {
        let mut menu = Menu::new(cx).width(width(above.as_ref()));
        menu.set_items(loading, cx);
        menu
    });
    let weak_menu = menu.downgrade();
    window
        .spawn(cx, async move |cx| {
            let session = session_id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { read_actions(&offers, &session) })
                .await;
            if let Ok(actions) = &result {
                let actions = actions.clone();
                let id = session_id.clone();
                workspace
                    .update(cx, |workspace, cx| {
                        if workspace.action_owner(&id) != options.owner.as_deref() { return; }
                        workspace.session_menu_mut().cache_actions(&id, actions);
                        cx.notify();
                    })
                    .ok();
            }
            weak_menu
                .update(cx, |menu, cx| {
                    let items = match result {
                        Ok(actions) => build_menu_items(&actions, session_id, anchor, workspace, options),
                        Err(error) => vec![MenuItem::Failed(error.to_string().into())],
                    };
                    let items = under(above.as_ref(), items, cx);
                    menu.set_items(items, cx);
                })
                .ok();
        })
        .detach();
    menu
}

/// A session's popover (rename, delete) under its sidebar row, at its leading edge. Make it a
/// child of the row.
pub(crate) fn row_anchored_popover(popover: AnyElement) -> AnyElement {
    Popover::new("session-popover-motion", Placement::below(), popover).into_any_element()
}

/// A session's popover under the title bar's "•••" button (or the update chip's card under the
/// chip), lined up with its trailing edge, as it's at the bar's end. Make it a child of the button.
pub(crate) fn title_anchored_popover(popover: AnyElement) -> AnyElement {
    Popover::new("session-popover-motion", Placement::below().align_end(), popover).into_any_element()
}

/// Shared target context passed into session popovers (`RenamePopover` / `ConfirmDeletePopover`).
pub struct PopoverTarget {
    pub session: String,
    pub client: BoxClient,
    pub live: bool,
    pub return_to: Option<FocusHandle>,
    pub workspace: WeakEntity<Workspace>,
}

// BOX-NEEDED: `confirm` currently carries a single `message` string rather than structured
// worktree name / uncommitted-file-count facts if a richer confirm layout is desired later.

/// Small popover under a row (or the title bar's "•••") for renaming a session.
pub struct RenamePopover {
    session: String,
    original: String,
    client: BoxClient,
    live: bool,
    field: Entity<TextField>,
    focus: FocusHandle,
    error: Option<String>,
    submitting: bool,
    restore_focus: Rc<Cell<bool>>,
    return_to: Option<FocusHandle>,
    workspace: WeakEntity<Workspace>,
    _field_sub: Subscription,
    _task: Option<Task<()>>,
}

impl Focusable for RenamePopover {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RenamePopover {
    pub fn new(
        target: PopoverTarget,
        original: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame();
            field.set_text(original.clone(), cx);
            field.select_range(0..original.len(), cx);
            field
        });
        let field_sub = cx.subscribe_in(&field, window, |this, _, event: &TextFieldEvent, window, cx| {
            match event {
                TextFieldEvent::Changed => {
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                }
                TextFieldEvent::Submit(_) => this.submit(true, window, cx),
                TextFieldEvent::Cancel => this.cancel(window, cx),
            }
        });
        let field_focus = field.focus_handle(cx);
        // The popover paints inside `deferred`, so its focus handle joins the dispatch tree after
        // the next frame; deferring focus ensures it lands cleanly on the text field.
        window.defer(cx, move |window, cx| window.focus(&field_focus, cx));
        Self {
            session: target.session,
            original,
            client: target.client,
            live: target.live,
            field,
            focus: cx.focus_handle(),
            error: None,
            submitting: false,
            restore_focus: Rc::new(Cell::new(true)),
            return_to: target.return_to,
            workspace: target.workspace,
            _field_sub: field_sub,
            _task: None,
        }
    }

    pub fn field(&self) -> &Entity<TextField> {
        &self.field
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        let return_to = self.return_to.clone();
        self.workspace
            .update(cx, |workspace, cx| workspace.close_session_popover(return_to, window, cx))
            .ok();
    }

    fn submit(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !restore_focus {
            self.restore_focus.set(false);
        }
        if self.submitting {
            return;
        }
        let next = self.field.read(cx).text().trim().to_owned();
        if next.is_empty() || next == self.original.trim() {
            let return_to = restore_focus.then(|| self.return_to.clone()).flatten();
            self.workspace
                .update(cx, |workspace, cx| {
                    if let Some(target) = return_to {
                        workspace.close_session_popover(Some(target), window, cx);
                    } else {
                        workspace.close_session_popover_no_focus(cx);
                    }
                })
                .ok();
            return;
        }

        let session = self.session.clone();
        let client = self.client.clone();
        let return_to = self.return_to.clone();
        if !self.live && !client.asleep() {
            let target = restore_focus.then_some(return_to).flatten();
            match rename(&client, &session, &next) {
                Ok(()) => {
                    self.workspace
                        .update(cx, |workspace, cx| workspace.finish_rename(target, window, cx))
                        .ok();
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                }
            }
            return;
        }

        self.submitting = true;
        self.restore_focus.set(restore_focus);
        let restore_focus_flag = self.restore_focus.clone();
        self.error = None;
        cx.notify();
        let window_handle: AnyWindowHandle = window.window_handle();
        let workspace = self.workspace.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = match client.wake().await {
                Ok(()) => cx.background_executor().spawn(async move { rename(&client, &session, &next) }).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(_) => {
                    if let Some(target) = restore_focus_flag.get().then_some(return_to).flatten() {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            workspace
                                .update(cx, |workspace, cx| workspace.finish_rename(Some(target), window, cx))
                                .ok();
                        });
                    } else {
                        workspace
                            .update(cx, |workspace, cx| workspace.finish_rename_no_focus(cx))
                            .ok();
                    }
                }
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.submitting = false;
                        this.error = Some(error.to_string());
                        cx.notify();
                    })
                    .ok();
                }
            }
        }));
    }
}

impl Render for RenamePopover {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let has_error = self.error.is_some();
        div()
            .id("rename-popover")
            .debug_selector(|| "rename-popover".into())
            .track_focus(&self.focus)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.submit(false, window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancel(window, cx);
                }
            }))
            .w(px(300.))
            .flex()
            .flex_col()
            .gap(space::S2)
            .popover_content(cx)
            .child(kuvo_ui::TextInput::new(&self.field).selector("rename-field-box").invalid(has_error))
            .children(self.error.as_ref().map(|error| kuvo_ui::Notice::said("rename-error", kuvo_ui::Tone::Error, error.clone())))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(
                        div()
                            .flex_1()
                            .text_ui(TypeSize::Caption)
                            .text_color(c.text_faint)
                            .child(if cfg!(target_os = "macos") { "Return to rename" } else { "Enter to rename" }),
                    )
                    .child(
                        Button::new("rename-cancel", "Cancel")
                            .size(ButtonSize::Small)
                            .disabled(self.submitting)
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        Button::new("rename-go", crate::waking::words(&self.client).filter(|_| self.submitting).unwrap_or_else(|| "Rename".into()))
                            .primary()
                            .size(ButtonSize::Small)
                            .loading(self.submitting)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(true, window, cx))),
                    ),
            )
    }
}

/// How deleting one on a computer that slept ended.
pub(crate) enum Ended {
    Deleted,
    /// It asks something else than what was confirmed: nothing is deleted yet.
    Asks(Confirm),
    Failed(String),
}

/// What deleting `session` comes to now, as its own computer says it.
fn live_confirm(client: BoxClient, session: &str) -> Result<Confirm, String> {
    let said = read_actions(&Offers { client, from: None }, session).map_err(|error| error.to_string())?;
    if let Some(held) = said.held {
        return Err(held);
    }
    said.actions.into_iter().find(|action| action.id == "delete").and_then(|action| action.confirm)
        .ok_or_else(|| kuvo_box::Error::BadAnswer("Kuvo didn’t say what deleting comes to.".into()).to_string())
}

/// Small popover under a row (or the title bar's "•••") confirming deletion in the box's words.
pub struct ConfirmDeletePopover {
    session: String,
    /// The session's title, for what's said of it once this is closed.
    name: String,
    confirm: Confirm,
    change: Option<&'static str>,
    client: BoxClient,
    live: bool,
    focus: FocusHandle,
    error: Option<String>,
    deleting: bool,
    /// Confirmed while its computer slept, and nothing sent to it yet: Cancel calls it off.
    waits: Option<Rc<Cell<bool>>>,
    restore_focus: Rc<Cell<bool>>,
    return_to: Option<FocusHandle>,
    workspace: WeakEntity<Workspace>,
    _task: Option<Task<()>>,
}

impl Focusable for ConfirmDeletePopover {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ConfirmDeletePopover {
    pub fn new(
        target: PopoverTarget,
        name: String,
        confirm: Confirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let popover_focus = focus.clone();
        window.defer(cx, move |window, cx| window.focus(&popover_focus, cx));
        Self {
            session: target.session,
            name,
            confirm,
            change: None,
            client: target.client,
            live: target.live,
            focus,
            error: None,
            deleting: false,
            waits: None,
            restore_focus: Rc::new(Cell::new(true)),
            return_to: target.return_to,
            workspace: target.workspace,
            _task: None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Cancel or Escape: while its computer is being woken, nothing is deleted.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.waits.take() {
            Some(called_off) => {
                called_off.set(true);
                let session = self.session.clone();
                self.workspace.update(cx, |workspace, _| workspace.session_menu_mut().deleting.remove(&session)).ok();
            }
            None if self.deleting => return,
            None => {}
        }
        let return_to = self.return_to.clone();
        self.workspace
            .update(cx, |workspace, cx| match return_to {
                Some(target) => workspace.close_session_popover(Some(target), window, cx),
                None => workspace.close_session_popover_no_focus(cx),
            })
            .ok();
    }

    /// A press outside: it closes. One confirmed while its computer slept goes on, and its row says
    /// so meanwhile.
    fn put_away(&mut self, cx: &mut Context<Self>) {
        self.restore_focus.set(false);
        if self.deleting && self.waits.is_none() {
            return;
        }
        let waking = self.deleting.then(|| crate::waking::words(&self.client)).flatten().map(|words| (self.session.clone(), words));
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.session_menu_mut().waking.extend(waking);
                workspace.close_session_popover_no_focus(cx);
            })
            .ok();
    }

    pub fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting {
            return;
        }
        if self.confirm.kept || self.client.asleep() {
            return self.delete_once_up(window, cx);
        }
        let session = self.session.clone();
        let client = self.client.clone();
        let confirm = self.confirm.clone();
        let return_to = self.return_to.clone();
        if !self.live {
            match delete(&client, &session, &confirm) {
                Ok(()) => {
                    self.workspace
                        .update(cx, |workspace, cx| workspace.finish_delete(&session, return_to, window, cx))
                        .ok();
                }
                Err(ended) => self.take(ended, cx),
            }
            return;
        }

        self.deleting = true;
        self.restore_focus.set(true);
        let restore_focus_flag = self.restore_focus.clone();
        self.error = None;
        cx.notify();
        let window_handle: AnyWindowHandle = window.window_handle();
        let workspace = self.workspace.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let delete_id = session.clone();
            let result = cx
                .background_executor()
                .spawn(async move { delete(&client, &delete_id, &confirm) })
                .await;
            match result {
                Ok(()) => {
                    let target = restore_focus_flag.get().then_some(return_to).flatten();
                    let _ = window_handle.update(cx, |_, window, cx| {
                        workspace
                            .update(cx, |workspace, cx| workspace.finish_delete(&session, target, window, cx))
                            .ok();
                    });
                }
                Err(ended) => { this.update(cx, |this, cx| this.take(ended, cx)).ok(); }
            }
        }));
    }

    /// Confirmed from what's kept here: its computer is woken, says itself what deleting comes to,
    /// and where that's what was confirmed it's deleted, once. Anything else (it may hold the only
    /// copy of its files) is asked first.
    fn delete_once_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let called_off = Rc::new(Cell::new(false));
        self.deleting = true;
        self.waits = Some(called_off.clone());
        self.error = None;
        self.restore_focus.set(true);
        let (client, session, name, confirmed) = (self.client.clone(), self.session.clone(), self.name.clone(), self.confirm.clone());
        let (workspace, return_to, restore_focus) = (self.workspace.clone(), self.return_to.clone(), self.restore_focus.clone());
        workspace.update(cx, |workspace, _| workspace.session_menu_mut().deleting.insert(session.clone())).ok();
        cx.notify();
        let window_handle: AnyWindowHandle = window.window_handle();
        // (Not this popover's to drop: closed, it goes on.)
        cx.spawn(async move |this, cx| {
            let live = match client.wake().await {
                Ok(()) => {
                    let (client, session) = (client.clone(), session.clone());
                    cx.background_executor().spawn(async move { live_confirm(client, &session) }).await
                }
                Err(error) => Err(error.to_string()),
            };
            if called_off.get() {
                return;
            }
            let ended = match live {
                Err(why) => Ended::Failed(why),
                Ok(live) if live.message != confirmed.message || live.seen.is_some() && live.seen != confirmed.seen => Ended::Asks(live),
                Ok(live) => {
                    this.update(cx, |this, cx| {
                        this.waits = None;
                        cx.notify();
                    })
                    .ok();
                    let session = session.clone();
                    match cx.background_executor().spawn(async move { delete(&client, &session, &live) }).await {
                        Ok(()) => Ended::Deleted,
                        Err(ended) => ended,
                    }
                }
            };
            let return_to = return_to.filter(|_| restore_focus.get());
            let _ = window_handle.update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| workspace.deletion_ended(&session, &name, &this, ended, return_to, window, cx)).ok();
            });
        })
        .detach();
    }

    /// Not deleted: what its computer asks, or why.
    pub(crate) fn take(&mut self, ended: Ended, cx: &mut Context<Self>) {
        self.deleting = false;
        self.waits = None;
        match ended {
            Ended::Asks(confirm) => {
                self.error = None;
                self.change = kuvo_protocol::session_menu::delete_change(
                    self.confirm.seen.as_ref(), confirm.seen.as_ref(), self.confirm.kept,
                );
                self.confirm = confirm;
            }
            Ended::Failed(why) => self.error = Some(why),
            Ended::Deleted => {}
        }
        cx.notify();
    }
}

impl Render for ConfirmDeletePopover {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let busy = self.deleting;
        let label = if self.error.is_some() { "Try Again".to_owned() } else { self.confirm.label.clone() };
        div()
            .id("confirm-delete-popover")
            .debug_selector(|| "confirm-delete-popover".into())
            .track_focus(&self.focus)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.put_away(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancel(window, cx);
                }
            }))
            .w(px(300.))
            .flex()
            .flex_col()
            .gap(space::S2)
            .popover_content(cx)
            .child(
                div()
                    .debug_selector(|| "delete-confirm-title".into())
                    .text_ui(TypeSize::Small)
                    .medium()
                    .text_color(c.text)
                    .child(self.confirm.title.clone()),
            )
            .child(
                div()
                    .debug_selector(|| "delete-confirm-message".into())
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .children(self.confirm.message.split("\n\n").map(|part| div().child(part.to_owned())))
                    // Keep the warning visible and the buttons still, even if the change wraps.
                    .children(self.confirm.seen.as_ref().map(|_| {
                        let line = || div().col_start(1).row_start(1);
                        div().grid().grid_cols(1)
                            .child(line().invisible().child(kuvo_protocol::session_menu::DELETE_CHANGED))
                            .children(self.change.map(|words| {
                                line().debug_selector(move || format!("delete-change-{words}")).text_color(c.text).child(words)
                            }))
                    })),
            )
            .children(self.error.as_ref().map(|error| kuvo_ui::Notice::said("delete-error", kuvo_ui::Tone::Error, error.clone())))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .pt(space::S1)
                    .child(
                        Button::new("delete-cancel", "Cancel")
                            .size(ButtonSize::Small)
                            .disabled(self.deleting && self.waits.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        Button::new("delete-go", crate::waking::words(&self.client).filter(|_| busy).unwrap_or(label))
                            .destructive()
                            .size(ButtonSize::Small)
                            .loading(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx))),
                    ),
            )
    }
}
