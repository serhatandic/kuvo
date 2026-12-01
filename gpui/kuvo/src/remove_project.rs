//! Remove Project, from a project's ••• in the sidebar: a confirm that says plainly what happens
//! (the project leaves Kuvo, its sessions are archived, its folder and files stay on disk), then
//! the box of the project's computer removes it (`DELETE kuvo/projects`). The lists change as that
//! box says; nothing is kept here but the open confirm.

use gpui::{AnyElement, Context, FocusHandle, Window};

use crate::workspace::Workspace;

/// The confirm open for a project: which (its key in the list), what it's called, its folder and
/// computer as the words say them, and whether the box is removing it or said why it couldn't.
pub struct Removing {
    key: String,
    name: String,
    folder: String,
    computer: String,
    busy: bool,
    error: Option<String>,
    focus: FocusHandle,
}

impl Workspace {
    /// Opens Remove Project's confirm for the project `key` names in the list.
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
        self.removing_project = Some(Removing { key: key.to_owned(), name: group.name, folder, computer, busy: false, error: None, focus });
        cx.notify();
    }

    /// The open confirm's words (its question, what it comes to, its button), for tests.
    pub fn remove_project_words(&self) -> Option<(String, String, String)> {
        let removing = self.removing_project.as_ref()?;
        Some((Self::remove_title(removing), Self::remove_message(removing), Self::remove_label(removing).to_owned()))
    }

    fn remove_title(removing: &Removing) -> String {
        format!("Remove “{}” from Kuvo?", removing.name)
    }

    fn remove_message(removing: &Removing) -> String {
        removing.error.clone().unwrap_or_else(|| {
            format!("Its sessions are archived. The folder {} on {} and its files stay on disk.", removing.folder, removing.computer)
        })
    }

    fn remove_label(removing: &Removing) -> &'static str {
        if removing.busy { "Removing…" } else { "Remove Project" }
    }

    /// Cancel or Escape: not while the box is removing it (its answer is the confirm's to show).
    fn close_remove_project(&mut self, cx: &mut Context<Self>) {
        if self.removing_project.as_ref().is_some_and(|removing| removing.busy) {
            return;
        }
        self.removing_project = None;
        cx.notify();
    }

    /// Asks the box of the project's computer to remove it.
    fn remove_project(&mut self, cx: &mut Context<Self>) {
        let Some(removing) = self.removing_project.as_ref().filter(|removing| !removing.busy) else { return };
        let (key, computer) = (removing.key.clone(), removing.computer.clone());
        let reached = match kuvo_box::sessions::project_elsewhere(&key) {
            Some((on, folder)) => self.client().peer(on).map(|client| (client, folder.to_owned())),
            None => Some((self.client().clone(), key.clone())),
        };
        let Some(removing) = self.removing_project.as_mut() else { return };
        let Some((client, folder)) = reached else {
            removing.error = Some(format!("{computer} can’t be reached now. Try again once it’s back."));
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
            let result = client.remove_project(&folder);
            done(self, result, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.remove_project(&folder) }).await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
        })
        .detach();
    }

    /// The confirm, over the window, while one is open.
    pub(crate) fn render_remove_project(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let removing = self.removing_project.as_ref()?;
        let (title, message, label) = (Self::remove_title(removing), Self::remove_message(removing), Self::remove_label(removing));
        let card = crate::settings::page::confirm_card(
            crate::settings::page::ConfirmIds { card: "remove-project-confirm", cancel: "remove-project-cancel", go: "remove-project-go" },
            &removing.focus,
            (title, message, label.to_owned()),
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
