//! Remove Project, from a project's ••• in the sidebar, on whichever computer holds it: a confirm
//! in that computer's words (`GET kuvo/projects/remove`, asked of this app's box with the computer
//! named: the project leaves Kuvo, its sessions are archived, its folder and files stay on disk),
//! with its choice to move the folder to the Trash too; then that computer removes it
//! (`DELETE kuvo/projects`). One that sleeps is asked about from what's kept here and woken only
//! once that's confirmed; the button says so, Cancel calls it off, and put away meanwhile it goes on
//! and shows again as it stands. That computer away, the box refuses in words and nothing is kept
//! to do later: Try Again asks once more. The lists change as the boxes say; nothing is kept here
//! but the open confirm.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
    div,
};
use kuvo_box::BoxClient;
use kuvo_box::session_actions::{ProjectOn, Removal, RemovalSaid};
use kuvo_ui::{ActiveTheme, StyledType, TypeSize, small::Checkbox, theme::space};

use crate::workspace::Workspace;

/// How long a folder's own line is at most before it's cut in its middle (in characters).
const FOLDER_LINE: usize = 48;

/// The confirm open for a project: which (its key in the list), what it's called, its folder and
/// computer as the words say them (`on`: another computer's key), the words of the computer that
/// holds it and its choice, once read. A failed read can only be retried.
#[derive(Clone)]
pub struct Removing {
    key: String,
    name: String,
    folder: String,
    computer: String,
    on: Option<String>,
    words: Option<Removal>,
    /// Those are said from what's kept here: its computer sleeps, and is asked itself before its
    /// folder is deleted.
    kept: bool,
    checking: bool,
    delete_folder: bool,
    busy: bool,
    /// What its button says while its computer is woken for what was asked.
    waking: Option<String>,
    /// Cancel calls it off while nothing has been sent.
    called_off: Rc<Cell<bool>>,
    error: Option<String>,
    focus: FocusHandle,
}

/// How going ahead with it ended.
enum Ended {
    Removed,
    /// Its computer says something else of the folder than what was confirmed: asked again.
    Asks(Removal),
    CalledOff,
    Failed(kuvo_box::Error),
}

impl Removing {
    fn on(&self) -> ProjectOn<'_> {
        self.on.as_deref().map_or(ProjectOn::Here, ProjectOn::Computer)
    }

    /// The folder to delete as the project goes, where its computer offers it and it's picked.
    fn folder_to_delete(&self) -> Option<String> {
        let choice = self.words.as_ref()?.delete_folder.as_ref()?;
        (self.delete_folder && choice.can).then(|| choice.directory.clone())
    }
}

/// Once `there`, the computer it's asked of, is up (none: it doesn't sleep). It didn't wake:
/// nothing was asked of it.
async fn awake(there: Option<BoxClient>) -> kuvo_box::Result<()> {
    match there {
        Some(there) => there.wake().await,
        None => Ok(()),
    }
}

/// Whether deleting the folder comes to what was confirmed, as its computer says it now.
fn same_folder(asked: &Removal, live: &Removal) -> bool {
    match (&asked.delete_folder, &live.delete_folder) {
        (Some(asked), Some(live)) => live.can && live.directory == asked.directory && live.body == asked.body,
        _ => false,
    }
}

impl Workspace {
    /// The box of the project `key` names, and its folder there (none: its computer can't be
    /// reached now).
    pub(crate) fn project_box(&self, key: &str) -> Option<(kuvo_box::BoxClient, String)> {
        match kuvo_box::sessions::project_elsewhere(key) {
            Some((on, folder)) => self.client().peer(on).map(|client| (client, folder.to_owned())),
            None => Some((self.client().clone(), key.to_owned())),
        }
    }

    /// Opens Remove Project's confirm for the project `key` names in the list, on whichever
    /// computer holds it, once that computer has said what it asks (or why it can't).
    pub fn ask_remove_project(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let listing = self.listing();
        let Some(group) = listing.sidebar().projects.iter().find(|group| group.directory == key).cloned() else { return };
        // (Its computer by the list's key for it, whether or not it has a project record yet: one
        // only its sessions list is still that computer's, never this one's.)
        let (on, folder) = match kuvo_box::sessions::project_elsewhere(key) {
            Some((on, folder)) => (Some(on.to_owned()), folder.to_owned()),
            None => (None, key.to_owned()),
        };
        let computer = match &on {
            Some(on) => listing.project(key).and_then(|project| project.on.as_ref()).map(|on| on.name.clone()).or(group.computer.clone()).unwrap_or_else(|| on.clone()),
            None => self.box_name().to_string(),
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // (Confirmed and closed while its computer was being woken: as it stands, never asked twice.)
        if let Some(under_way) = self.removals_under_way.remove(key) {
            self.removing_project = Some(Removing { focus, ..under_way });
            cx.notify();
            return;
        }
        let removing = Removing {
            key: key.to_owned(),
            name: group.name,
            folder,
            computer,
            on,
            words: None,
            kept: false,
            checking: false,
            delete_folder: false,
            busy: false,
            waking: None,
            called_off: Rc::default(),
            error: None,
            focus,
        };
        // (Another computer's words come over the relay: its confirm opens at once, waiting for
        // them. This computer's, once they're here. Either way only the one asked last is filled
        // in: an earlier answer coming late never opens over it, nor after it's closed.)
        self.removing_project = removing.on.is_some().then(|| Removing { checking: true, ..removing.clone() });
        cx.notify();
        self.read_removal(removing, cx);
    }

    /// Asks the box what removing `removing`'s project comes to, there; the open confirm (Try
    /// Again) stays while it's asked.
    fn read_removal(&mut self, removing: Removing, cx: &mut Context<Self>) {
        let client = self.client().clone();
        let here = self.box_name().to_string();
        let again = self.removing_project.is_some();
        // (One that sleeps isn't woken to ask: this computer says it from what it keeps.)
        let kept = self.sleeping_owner(&removing).is_some();
        let said = if kept { RemovalSaid::Kept } else { RemovalSaid::Live };
        let read = move |this: &mut Self, result: kuvo_box::Result<Removal>, removing: Removing, cx: &mut Context<Self>| {
            let (words, error) = match result {
                Ok(words) => (Some(words), None),
                // (This computer's box can't take it to the other computer yet.)
                Err(kuvo_box::Error::NeedsUpdating { .. }) if removing.on.is_some() => {
                    (None, Some(format!("{here} needs a newer version of Kuvo to remove projects on {}. It updates by itself: try again once it has.", removing.computer)))
                }
                Err(error) => (None, Some(error.to_string())),
            };
            this.removing_project = Some(Removing { words, kept, error, checking: false, delete_folder: false, busy: false, waking: None, ..removing });
            cx.notify();
        };
        // (Read at once where nothing's to be seen meanwhile; another computer's, waited for in
        // its open confirm.)
        if !self.live() && !again {
            let result = client.project_removal(&removing.folder, removing.on(), said);
            read(self, result, removing, cx);
            return;
        }
        if let Some(open) = self.removing_project.as_mut() {
            open.checking = true;
            cx.notify();
        }
        self.removals_asked += 1;
        let asked = self.removals_asked;
        cx.spawn(async move |this, cx| {
            let (folder, on) = (removing.folder.clone(), removing.on.clone());
            let result = cx.background_executor().spawn(async move { client.project_removal(&folder, on.as_deref().map_or(ProjectOn::Here, ProjectOn::Computer), said) }).await;
            this.update(cx, |this, cx| {
                let open = this.removing_project.as_ref().map(|open| open.key.as_str());
                let still = if again { open == Some(removing.key.as_str()) } else { open.is_none() };
                if this.removals_asked == asked && still {
                    this.removals_asked += 1;
                    read(this, result, removing, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The computer that holds `removing`'s project, where it sleeps.
    fn sleeping_owner(&self, removing: &Removing) -> Option<BoxClient> {
        let on = removing.on.as_deref()?;
        Some(self.client().peer_for_owner(on, &removing.computer)).filter(BoxClient::asleep)
    }

    /// The open confirm's words (its question, what it comes to, its button), for tests.
    pub fn remove_project_words(&self) -> Option<(String, String, String)> {
        let removing = self.removing_project.as_ref()?;
        Some((Self::remove_title(removing), removing.error.clone().unwrap_or_else(|| Self::remove_message(removing)), Self::remove_label(removing)))
    }

    /// The open confirm's folder on its own line: as it's shown, and whole (its tooltip), for tests.
    pub fn remove_project_folder_line(&self) -> Option<(String, String)> {
        let removing = self.removing_project.as_ref()?;
        Self::remove_message(removing).contains(&removing.folder).then(|| (kuvo_ui::middle_cut(&removing.folder, FOLDER_LINE), removing.folder.clone()))
    }

    fn remove_title(removing: &Removing) -> String {
        match &removing.words {
            Some(words) => words.confirm.title.clone(),
            None if removing.on.is_some() => format!("Remove {} on {}?", removing.name, removing.computer),
            None => format!("Remove “{}” from Kuvo?", removing.name),
        }
    }

    fn remove_message(removing: &Removing) -> String {
        match &removing.words {
            Some(words) => match (removing.folder_to_delete(), &words.delete_folder) {
                (Some(_), Some(choice)) => choice.body.clone(),
                _ => words.confirm.body.clone(),
            },
            None => removing.error.clone().unwrap_or_else(|| format!("Waiting for {}…", removing.computer)),
        }
    }

    fn remove_label(removing: &Removing) -> String {
        if let Some(waking) = removing.waking.as_ref().filter(|_| removing.busy || removing.checking) {
            return waking.clone();
        }
        if removing.busy {
            return "Removing…".to_owned();
        }
        if removing.checking {
            return "Checking…".to_owned();
        }
        match &removing.words {
            Some(_) if removing.error.is_some() => "Try Again".to_owned(),
            Some(words) => match (removing.folder_to_delete(), &words.delete_folder) {
                (Some(_), Some(choice)) => choice.button.clone(),
                _ => words.confirm.button.clone(),
            },
            None => "Try Again".to_owned(),
        }
    }

    /// Cancel or Escape: not once it's sent (its answer is the confirm's to show). While its
    /// computer is being woken nothing has been, and it's called off.
    pub fn cancel_remove_project(&mut self, cx: &mut Context<Self>) {
        let Some(removing) = self.removing_project.take_if(|removing| !removing.busy || removing.waking.is_some()) else { return };
        removing.called_off.set(true);
        cx.notify();
    }

    /// A press outside: not while the box is removing it, but while its computer is being woken,
    /// which can take a while: it goes on without the confirm, and Remove Project shows it again.
    pub fn close_remove_project(&mut self, cx: &mut Context<Self>) {
        if self.removing_project.as_ref().is_some_and(|removing| removing.busy && removing.waking.is_none()) {
            return;
        }
        if let Some(removing) = self.removing_project.take().filter(|removing| removing.busy) {
            self.removals_under_way.insert(removing.key.clone(), removing);
        }
        cx.notify();
    }

    /// The folder to go to the Trash too, or not (its checkbox; shots pick it).
    pub fn pick_delete_folder(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(removing) = self.removing_project.as_mut().filter(|removing| !removing.busy && !removing.checking) {
            removing.delete_folder = on;
            removing.error = None;
            cx.notify();
        }
    }

    /// Asks the box to have the computer that holds the project remove it, and its folder where
    /// that's picked; where what it comes to couldn't be read, asks for that again instead.
    pub fn remove_project(&mut self, cx: &mut Context<Self>) {
        let Some(removing) = self.removing_project.as_ref().filter(|removing| !removing.busy && !removing.checking) else { return };
        if removing.words.is_none() {
            let removing = removing.clone();
            self.read_removal(removing, cx);
            return;
        }
        let (key, folder, on, delete) = (removing.key.clone(), removing.folder.clone(), removing.on.clone(), removing.folder_to_delete());
        let client = self.client().clone();
        let there = self.sleeping_owner(removing);
        // (What deleting its folder comes to is asked of it again, where that was said from here.)
        let asked = (removing.kept || there.is_some()).then(|| delete.is_some().then(|| removing.words.clone()).flatten()).flatten();
        let what = format!("Couldn’t remove {} on {}.", removing.name, removing.computer);
        let not_yet = format!("{} on {} isn’t removed yet. Choose Remove Project again to see what would be lost.", removing.name, removing.computer);
        let Some(removing) = self.removing_project.as_mut() else { return };
        removing.busy = true;
        removing.waking = there.as_ref().and_then(crate::waking::words);
        removing.error = None;
        removing.called_off = Rc::default();
        let called_off = removing.called_off.clone();
        cx.notify();
        let done = move |this: &mut Self, ended: Ended, cx: &mut Context<Self>| {
            // (Asked anew since: this one's over.)
            if matches!(ended, Ended::CalledOff) {
                return;
            }
            let closed = this.removals_under_way.remove(&key).is_some();
            match ended {
                Ended::CalledOff => {}
                Ended::Removed => {
                    this.forget_project_fold(&key, cx);
                    // (The list as the box says it now, where it isn't heard as it changes.)
                    if this.removing_project.as_ref().is_some_and(|removing| removing.key == key) {
                        this.removing_project = None;
                    }
                    this.refresh_list_after_action(cx);
                }
                // (Its confirm was closed meanwhile: said where the list says what couldn't be done.)
                Ended::Failed(error) if closed => this.session_menu_mut().action_error = Some(format!("{what} {error}").into()),
                Ended::Asks(_) if closed => this.session_menu_mut().action_error = Some(not_yet.into()),
                Ended::Asks(words) => {
                    if let Some(removing) = this.removing_project.as_mut().filter(|removing| removing.key == key) {
                        removing.delete_folder = words.delete_folder.as_ref().is_some_and(|choice| choice.can);
                        *removing = Removing { words: Some(words), kept: false, busy: false, waking: None, ..removing.clone() };
                    }
                }
                // (It didn't wake, so nothing was sent: Try Again is the same removal.)
                Ended::Failed(error) if kuvo_box::boxes::wake_failed(&error) => {
                    if let Some(removing) = this.removing_project.as_mut().filter(|removing| removing.key == key) {
                        *removing = Removing { busy: false, waking: None, error: Some(error.to_string()), ..removing.clone() };
                    }
                }
                // (Refused, or not known to be done: what it comes to is read again before anything
                // is sent again, never the same removal resent.)
                Ended::Failed(error) => {
                    if let Some(removing) = this.removing_project.as_mut().filter(|removing| removing.key == key) {
                        removing.busy = false;
                        removing.waking = None;
                        removing.error = Some(error.to_string());
                        removing.words = None;
                        removing.delete_folder = false;
                    }
                }
            }
            cx.notify();
        };
        let remove = {
            let (client, folder, on) = (client.clone(), folder.clone(), on.clone());
            move || match client.remove_project(&folder, on.as_deref().map_or(ProjectOn::Here, ProjectOn::Computer), delete.as_deref()) {
                Ok(()) => Ended::Removed,
                Err(error) => Ended::Failed(error),
            }
        };
        if !self.live() && there.is_none() && asked.is_none() {
            let ended = remove();
            done(self, ended, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let up = awake(there).await;
            let live = match (&up, &asked) {
                (Ok(()), Some(_)) => Some(cx.background_executor().spawn(async move { client.project_removal(&folder, on.as_deref().map_or(ProjectOn::Here, ProjectOn::Computer), RemovalSaid::Live) }).await),
                _ => None,
            };
            let ended = if called_off.get() {
                Ended::CalledOff
            } else {
                match (up, live) {
                    (Err(error), _) | (_, Some(Err(error))) => Ended::Failed(error),
                    (_, Some(Ok(live))) if asked.as_ref().is_some_and(|asked| !same_folder(asked, &live)) => Ended::Asks(live),
                    _ => {
                        // (Sent from here on: there's no calling it off.)
                        this.update(cx, |this, cx| {
                            for removing in this.removing_project.iter_mut().chain(this.removals_under_way.values_mut()).filter(|removing| Rc::ptr_eq(&removing.called_off, &called_off)) {
                                removing.waking = None;
                            }
                            cx.notify();
                        })
                        .ok();
                        cx.background_executor().spawn(async move { remove() }).await
                    }
                }
            };
            this.update(cx, |this, cx| done(this, ended, cx)).ok();
        })
        .detach();
    }

    /// What the confirm comes to, its folder on a line of its own (one line, cut in its middle,
    /// whole on hover) so a long one never breaks the sentence around it.
    fn render_remove_message(removing: &Removing, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let message = Self::remove_message(removing);
        let part = |selector: &'static str, words: &str| div().debug_selector(move || selector.into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(words.trim().to_owned());
        let Some((before, after)) = message.split_once(removing.folder.as_str()).filter(|_| !removing.folder.is_empty()) else {
            return part("remove-project-message", &message).into_any_element();
        };
        let whole = SharedString::from(removing.folder.clone());
        let line = div()
            .id("remove-project-folder")
            .debug_selector(|| "remove-project-folder".into())
            .w_full()
            .min_w_0()
            .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(whole.clone()).build(cx))
            .child(kuvo_ui::PathLine::new(removing.folder.clone()).most(FOLDER_LINE).color(c.text));
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(part("remove-project-message", before))
            .child(line)
            .children((!after.trim().is_empty()).then(|| part("remove-project-message-after", after)))
            .into_any_element()
    }

    /// The folder choice is absent when the computer cannot delete the folder.
    fn render_delete_folder(removing: &Removing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let choice = removing.words.as_ref()?.delete_folder.as_ref()?;
        let checkbox = Checkbox::new("remove-project-delete-folder", removing.delete_folder && choice.can)
            .label(choice.label.clone())
            .disabled(!choice.can || removing.busy || removing.checking)
            .on_change({
                let workspace = cx.entity().downgrade();
                move |on, _, cx| {
                    workspace.update(cx, |workspace, cx| workspace.pick_delete_folder(on, cx)).ok();
                }
            });
        Some(div().pt(space::S1).child(checkbox).into_any_element())
    }

    /// The confirm, over the window, while one is open.
    pub(crate) fn render_remove_project(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let removing = self.removing_project.clone()?;
        let (title, label) = (Self::remove_title(&removing), Self::remove_label(&removing));
        // (What went wrong comes under what it comes to, which Try Again would still do.)
        let error = removing.error.clone().filter(|_| removing.words.is_some());
        let message = gpui::div().flex().flex_col().gap(space::S2)
            .child(Self::render_remove_message(&removing, cx))
            .children(error.map(|error| kuvo_ui::Notice::said("remove-project-error", kuvo_ui::Tone::Error, error)));
        let choice = Self::render_delete_folder(&removing, cx);
        let card = kuvo_ui::ConfirmDialog::new("remove-project-confirm", title, label)
            .message_element(message)
            .when_some(choice, |d, choice| d.choice(choice))
            .button_ids("remove-project-cancel", "remove-project-go")
            .track_focus(&removing.focus)
            .on_cancel(crate::overlay::closing(cx, |this: &mut Self, _, cx| this.cancel_remove_project(cx)))
            .on_confirm(crate::overlay::closing(cx, |this: &mut Self, _, cx| this.remove_project(cx)));
        // (Its card takes its own presses, so only the dimming around it dismisses: #5475.)
        Some(crate::overlay::sheet("remove-project-sheet", gpui::div().id("remove-project-card").occlude().child(card), crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_remove_project(cx)), cx))
    }
}
