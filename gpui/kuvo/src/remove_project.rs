//! Remove Project, from a project's ••• in the sidebar: a confirm in the words of the box of the
//! project's computer (`GET kuvo/projects/remove`: the project leaves Kuvo, its sessions are
//! archived, its folder and files stay on disk), with its choice to move the folder to the Trash
//! too; then that box removes it (`DELETE kuvo/projects`). The lists change as that box says;
//! nothing is kept here but the open confirm. (A box from before `projects.remove` has no words or
//! choice of its own: the confirm says what it does, as it always did.)

use gpui::{AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Styled, Window, div, px};
use kuvo_box::BoxClient;
use kuvo_box::session_actions::Removal;
use kuvo_ui::{ActiveTheme, StyledType, TypeSize, small::Checkbox, theme::space};

use crate::workspace::Workspace;

/// The confirm open for a project: which (its key in the list), what it's called, its folder and
/// computer as the words say them, the box's words and choice (none from an older box, or before
/// they're read), whether the folder is to go too, and whether the box is removing it or said why
/// it couldn't.
pub struct Removing {
    key: String,
    name: String,
    folder: String,
    computer: String,
    words: Option<Removal>,
    delete_folder: bool,
    busy: bool,
    error: Option<String>,
    focus: FocusHandle,
}

impl Removing {
    /// The folder to delete as the project goes, where its box offers it and it's picked.
    fn folder_to_delete(&self) -> Option<String> {
        let choice = &self.words.as_ref()?.delete_folder;
        (self.delete_folder && choice.can).then(|| choice.directory.clone())
    }
}

impl Workspace {
    /// The box of the project `key` names, and its folder there (none: its computer can't be
    /// reached now).
    pub(crate) fn project_box(&self, key: &str) -> Option<(BoxClient, String)> {
        match kuvo_box::sessions::project_elsewhere(key) {
            Some((on, folder)) => self.client().peer(on).map(|client| (client, folder.to_owned())),
            None => Some((self.client().clone(), key.to_owned())),
        }
    }

    /// Opens Remove Project's confirm for the project `key` names in the list, once its box has
    /// said what it asks.
    pub fn ask_remove_project(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let listing = self.listing();
        let Some(group) = listing.sidebar().projects.into_iter().find(|group| group.directory == key) else { return };
        let on = listing.project(key).and_then(|project| project.on.clone());
        // (Another computer's only while it can be changed from here: away, its rows have no actions.)
        if on.as_ref().is_some_and(|on| !on.manages()) {
            return;
        }
        let folder = kuvo_box::sessions::project_elsewhere(key).map_or(key, |(_, folder)| folder).to_owned();
        let computer = on.map_or_else(|| self.box_name().to_string(), |on| on.name);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let removing = Removing { key: key.to_owned(), name: group.name, folder, computer, words: None, delete_folder: false, busy: false, error: None, focus };
        let Some((client, folder)) = self.project_box(key) else {
            self.removing_project = Some(Removing { error: Some(Self::unreachable(&removing.computer)), ..removing });
            cx.notify();
            return;
        };
        let read = move |this: &mut Self, result: kuvo_box::Result<Option<Removal>>, cx: &mut Context<Self>| {
            let (words, error) = match result {
                Ok(words) => (words, None),
                Err(error) => (None, Some(error.to_string())),
            };
            this.removing_project = Some(Removing { words, error, ..removing });
            cx.notify();
        };
        if !self.live() {
            let result = client.project_removal(&folder);
            read(self, result, cx);
            return;
        }
        // (Shown once its words are here, and only the one asked last: an earlier answer coming
        // late never opens over it, nor after it's closed.)
        self.removing_project = None;
        self.removals_asked += 1;
        let asked = self.removals_asked;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.project_removal(&folder) }).await;
            this.update(cx, |this, cx| {
                if this.removals_asked == asked && this.removing_project.is_none() {
                    this.removals_asked += 1;
                    read(this, result, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn unreachable(computer: &str) -> String {
        format!("{computer} can’t be reached now. Try again once it’s back.")
    }

    /// The open confirm's words (its question, what it comes to, its button), for tests.
    pub fn remove_project_words(&self) -> Option<(String, String, String)> {
        let removing = self.removing_project.as_ref()?;
        Some((Self::remove_title(removing), Self::remove_message(removing), Self::remove_label(removing)))
    }

    /// Why the open confirm's folder can't go too, as its box says it, for tests.
    pub fn remove_project_why_kept(&self) -> Option<String> {
        let choice = &self.removing_project.as_ref()?.words.as_ref()?.delete_folder;
        choice.message.clone().filter(|_| !choice.can)
    }

    fn remove_title(removing: &Removing) -> String {
        match &removing.words {
            Some(words) => words.confirm.title.clone(),
            None => format!("Remove “{}” from Kuvo?", removing.name),
        }
    }

    fn remove_message(removing: &Removing) -> String {
        if let Some(error) = &removing.error {
            return error.clone();
        }
        match &removing.words {
            Some(words) if removing.folder_to_delete().is_some() => words.delete_folder.body.clone(),
            Some(words) => words.confirm.body.clone(),
            None => format!("Its sessions are archived. The folder {} on {} and its files stay on disk.", removing.folder, removing.computer),
        }
    }

    fn remove_label(removing: &Removing) -> String {
        if removing.busy {
            return "Removing…".to_owned();
        }
        match &removing.words {
            Some(words) if removing.folder_to_delete().is_some() => words.delete_folder.button.clone(),
            Some(words) => words.confirm.button.clone(),
            None => "Remove Project".to_owned(),
        }
    }

    /// Cancel or Escape: not while the box is removing it (its answer is the confirm's to show).
    fn close_remove_project(&mut self, cx: &mut Context<Self>) {
        if self.removing_project.as_ref().is_some_and(|removing| removing.busy) {
            return;
        }
        self.removing_project = None;
        cx.notify();
    }

    /// The folder to go to the Trash too, or not (its checkbox; shots pick it).
    pub fn pick_delete_folder(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(removing) = self.removing_project.as_mut().filter(|removing| !removing.busy) {
            removing.delete_folder = on;
            removing.error = None;
            cx.notify();
        }
    }

    /// Asks the box of the project's computer to remove it, and its folder where that's picked.
    fn remove_project(&mut self, cx: &mut Context<Self>) {
        let Some(removing) = self.removing_project.as_ref().filter(|removing| !removing.busy) else { return };
        let (key, computer, delete) = (removing.key.clone(), removing.computer.clone(), removing.folder_to_delete());
        let reached = self.project_box(&key);
        let Some(removing) = self.removing_project.as_mut() else { return };
        let Some((client, folder)) = reached else {
            removing.error = Some(Self::unreachable(&computer));
            cx.notify();
            return;
        };
        removing.busy = true;
        removing.error = None;
        cx.notify();
        let done = move |this: &mut Self, result: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            match result {
                Ok(()) => {
                    // (The list as the box says it now, where it isn't heard as it changes.)
                    if this.removing_project.as_ref().is_some_and(|removing| removing.key == key) {
                        this.removing_project = None;
                    }
                    this.refresh_list_after_action(cx);
                }
                Err(error) => {
                    if let Some(removing) = this.removing_project.as_mut().filter(|removing| removing.key == key) {
                        removing.busy = false;
                        removing.error = Some(error.to_string());
                    }
                }
            }
            cx.notify();
        };
        if !self.live() {
            let result = client.remove_project(&folder, delete.as_deref());
            done(self, result, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.remove_project(&folder, delete.as_deref()) }).await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        })
        .detach();
    }

    /// The box's choice to delete the folder too: its checkbox, and why it can't be picked now
    /// where it can't.
    fn render_delete_folder(removing: &Removing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let choice = &removing.words.as_ref()?.delete_folder;
        let c = cx.theme().colors.clone();
        let checkbox = Checkbox::new("remove-project-delete-folder", removing.delete_folder && choice.can)
            .label(choice.label.clone())
            .disabled(!choice.can || removing.busy)
            .on_change({
                let workspace = cx.entity().downgrade();
                move |on, _, cx| {
                    workspace.update(cx, |workspace, cx| workspace.pick_delete_folder(on, cx)).ok();
                }
            });
        let why = choice.message.clone().filter(|_| !choice.can).map(|message| {
            div().debug_selector(|| "remove-project-delete-folder-why".into()).pl(px(24.)).text_ui(TypeSize::Small).text_color(c.text_faint).child(message)
        });
        Some(div().flex().flex_col().gap(space::S1).pt(space::S1).child(checkbox).children(why).into_any_element())
    }

    /// The confirm, over the window, while one is open.
    pub(crate) fn render_remove_project(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let removing = self.removing_project.as_ref()?;
        let words = (Self::remove_title(removing), Self::remove_message(removing), Self::remove_label(removing));
        let choice = Self::render_delete_folder(removing, cx);
        let removing = self.removing_project.as_ref()?;
        let card = crate::settings::page::confirm_card_with(
            crate::settings::page::ConfirmIds { card: "remove-project-confirm", cancel: "remove-project-cancel", go: "remove-project-go" },
            &removing.focus,
            words,
            choice,
            cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.close_remove_project(cx)),
            cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_remove_project(cx);
                }
            }),
            cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.remove_project(cx)),
            cx,
        );
        Some(crate::overlay::sheet("remove-project-sheet", card, cx))
    }
}
