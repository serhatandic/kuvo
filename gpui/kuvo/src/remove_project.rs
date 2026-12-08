//! Remove Project, from a project's ••• in the sidebar, on whichever computer holds it: a confirm
//! in that computer's words (`GET kuvo/projects/remove`, asked of this app's box with the computer
//! named: the project leaves Kuvo, its sessions are archived, its folder and files stay on disk),
//! with its choice to move the folder to the Trash too; then that computer removes it
//! (`DELETE kuvo/projects`). That computer away, the box refuses in words and nothing is kept to
//! do later: Try Again asks once more. The lists change as the boxes say; nothing is kept here but
//! the open confirm. (A box of this computer from before `projects.remove` has no words or choice
//! of its own: the confirm says what it does, as it always did.)

use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use kuvo_box::session_actions::{ProjectOn, Removal};
use kuvo_ui::{ActiveTheme, StyledType, TypeSize, small::Checkbox, theme::space};

use crate::workspace::Workspace;

/// How long a folder's own line is at most before it's cut in its middle (in characters).
const FOLDER_LINE: usize = 48;

/// The confirm open for a project: which (its key in the list), what it's called, its folder and
/// computer as the words say them (`on`: another computer's key), the words of the computer that
/// holds it and its choice (none from an older box, or before they're read), whether those words
/// couldn't be read (the confirm then asks again), whether the folder is to go too, and whether
/// the box is removing it or said why it couldn't.
#[derive(Clone)]
pub struct Removing {
    key: String,
    name: String,
    folder: String,
    computer: String,
    on: Option<String>,
    words: Option<Removal>,
    unread: bool,
    checking: bool,
    delete_folder: bool,
    busy: bool,
    error: Option<String>,
    focus: FocusHandle,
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
        let Some(group) = listing.sidebar().projects.into_iter().find(|group| group.directory == key) else { return };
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
        let removing = Removing {
            key: key.to_owned(),
            name: group.name,
            folder,
            computer,
            on,
            words: None,
            unread: false,
            checking: false,
            delete_folder: false,
            busy: false,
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
        let read = move |this: &mut Self, result: kuvo_box::Result<Option<Removal>>, removing: Removing, cx: &mut Context<Self>| {
            let (words, error) = match result {
                Ok(words) => (words, None),
                // (This computer's box can't take it to the other computer yet.)
                Err(kuvo_box::Error::NeedsUpdating { .. }) if removing.on.is_some() => {
                    (None, Some(format!("{here} needs a newer Kuvo Code to remove projects on {}. It updates by itself: try again once it has.", removing.computer)))
                }
                Err(error) => (None, Some(error.to_string())),
            };
            let unread = error.is_some();
            this.removing_project = Some(Removing { words, error, unread, checking: false, delete_folder: false, busy: false, ..removing });
            cx.notify();
        };
        // (Read at once where nothing's to be seen meanwhile; another computer's, waited for in
        // its open confirm.)
        if !self.live() && !again {
            let result = client.project_removal(&removing.folder, removing.on());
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
            let ask = removing.clone();
            let result = cx.background_executor().spawn(async move { client.project_removal(&ask.folder, ask.on()) }).await;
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

    /// The open confirm's words (its question, what it comes to, its button), for tests.
    pub fn remove_project_words(&self) -> Option<(String, String, String)> {
        let removing = self.removing_project.as_ref()?;
        Some((Self::remove_title(removing), Self::remove_message(removing), Self::remove_label(removing)))
    }

    /// Why the open confirm's folder can't go too, as its box says it, for tests.
    pub fn remove_project_why_kept(&self) -> Option<String> {
        let choice = self.removing_project.as_ref()?.words.as_ref()?.delete_folder.as_ref()?;
        choice.message.clone().filter(|_| !choice.can)
    }

    /// The open confirm's folder on its own line: as it's shown, and whole (its tooltip), for tests.
    pub fn remove_project_folder_line(&self) -> Option<(String, String)> {
        let removing = self.removing_project.as_ref()?;
        Self::remove_message(removing).contains(&removing.folder).then(|| (middle_cut(&removing.folder, FOLDER_LINE), removing.folder.clone()))
    }

    fn remove_title(removing: &Removing) -> String {
        match &removing.words {
            Some(words) => words.confirm.title.clone(),
            None if removing.on.is_some() => format!("Remove {} on {}?", removing.name, removing.computer),
            None => format!("Remove “{}” from Kuvo?", removing.name),
        }
    }

    fn remove_message(removing: &Removing) -> String {
        if let Some(error) = &removing.error {
            return error.clone();
        }
        match &removing.words {
            Some(words) => match (removing.folder_to_delete(), &words.delete_folder) {
                (Some(_), Some(choice)) => choice.body.clone(),
                _ => words.confirm.body.clone(),
            },
            // (Another computer's words on their way.)
            None if removing.checking && removing.on.is_some() => format!("Waiting for {}…", removing.computer),
            None => format!("Its sessions are archived. The folder {} on {} and its files stay on disk.", removing.folder, removing.computer),
        }
    }

    fn remove_label(removing: &Removing) -> String {
        if removing.busy {
            return "Removing…".to_owned();
        }
        if removing.checking {
            return "Checking…".to_owned();
        }
        if removing.unread {
            return "Try Again".to_owned();
        }
        match &removing.words {
            Some(words) => match (removing.folder_to_delete(), &words.delete_folder) {
                (Some(_), Some(choice)) => choice.button.clone(),
                _ => words.confirm.button.clone(),
            },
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
        if let Some(removing) = self.removing_project.as_mut().filter(|removing| !removing.busy && !removing.checking) {
            removing.delete_folder = on;
            removing.error = None;
            cx.notify();
        }
    }

    /// Asks the box to have the computer that holds the project remove it, and its folder where
    /// that's picked; where what it comes to couldn't be read, asks for that again instead.
    fn remove_project(&mut self, cx: &mut Context<Self>) {
        let Some(removing) = self.removing_project.as_ref().filter(|removing| !removing.busy && !removing.checking) else { return };
        if removing.unread {
            let removing = removing.clone();
            self.read_removal(removing, cx);
            return;
        }
        let (key, folder, on, delete) = (removing.key.clone(), removing.folder.clone(), removing.on.clone(), removing.folder_to_delete());
        let client = self.client().clone();
        let Some(removing) = self.removing_project.as_mut() else { return };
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
                // (Refused, or not known to be done: what it comes to is read again before anything
                // is sent again, never the same removal resent.)
                Err(error) => {
                    if let Some(removing) = this.removing_project.as_mut().filter(|removing| removing.key == key) {
                        removing.busy = false;
                        removing.error = Some(error.to_string());
                        removing.unread = true;
                        removing.words = None;
                        removing.delete_folder = false;
                    }
                }
            }
            cx.notify();
        };
        let remove = move || client.remove_project(&folder, on.as_deref().map_or(ProjectOn::Here, ProjectOn::Computer), delete.as_deref());
        if !self.live() {
            let result = remove();
            done(self, result, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { remove() }).await;
            this.update(cx, |this, cx| done(this, result, cx)).ok();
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
            .truncate()
            .text_mono(TypeSize::Caption)
            .text_color(c.text)
            .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(whole.clone()).build(cx))
            .child(middle_cut(&removing.folder, FOLDER_LINE));
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(part("remove-project-message", before))
            .child(line)
            .children((!after.trim().is_empty()).then(|| part("remove-project-message-after", after)))
            .into_any_element()
    }

    /// The choice of the computer that holds it to delete the folder too: its checkbox, and why
    /// it can't be picked now where it can't (an older box's way to say so), the muted line
    /// right under its label.
    fn render_delete_folder(removing: &Removing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let choice = removing.words.as_ref()?.delete_folder.as_ref()?;
        let c = cx.theme().colors.clone();
        let checkbox = Checkbox::new("remove-project-delete-folder", removing.delete_folder && choice.can)
            .label(choice.label.clone())
            .disabled(!choice.can || removing.busy || removing.checking)
            .on_change({
                let workspace = cx.entity().downgrade();
                move |on, _, cx| {
                    workspace.update(cx, |workspace, cx| workspace.pick_delete_folder(on, cx)).ok();
                }
            });
        // (Under the label: the box's 16 px and the gap after it.)
        let why = choice.message.clone().filter(|_| !choice.can).map(|message| {
            div().pl(px(16.) + space::S2).child(div().debug_selector(|| "remove-project-delete-folder-why".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).child(message))
        });
        Some(div().flex().flex_col().gap(space::S0_5).pt(space::S1).child(checkbox).children(why).into_any_element())
    }

    /// The confirm, over the window, while one is open.
    pub(crate) fn render_remove_project(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let removing = self.removing_project.clone()?;
        let (title, label) = (Self::remove_title(&removing), Self::remove_label(&removing));
        let message = Self::render_remove_message(&removing, cx);
        let choice = Self::render_delete_folder(&removing, cx);
        let card = crate::settings::page::confirm_card_parts(
            crate::settings::page::ConfirmIds { card: "remove-project-confirm", cancel: "remove-project-cancel", go: "remove-project-go", calm: false },
            &removing.focus,
            (title, message, label),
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
        // (Its card takes its own presses, so only the dimming around it dismisses: #5475.)
        Some(crate::overlay::sheet("remove-project-sheet", gpui::div().id("remove-project-card").occlude().child(card), crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_remove_project(cx)), cx))
    }
}

/// `path` in at most `most` characters, cut in its middle at its folders' edges: its first folders
/// and its last ones, with … between (its own name always whole).
fn middle_cut(path: &str, most: usize) -> String {
    // (A Windows computer's folders are parted by `\`.)
    let sep = if path.contains('\\') && !path.contains('/') { "\\" } else { "/" };
    let parts: Vec<&str> = path.split(sep).collect();
    if path.chars().count() <= most || parts.len() < 3 {
        return path.to_owned();
    }
    let shown = |head: usize, tail: usize| format!("{}{sep}…{sep}{}", parts[..head].join(sep), parts[parts.len() - tail..].join(sep));
    let (mut head, mut tail) = (1, 1);
    // (An absolute path's first part is empty: its first folder comes with it.)
    if parts[0].is_empty() && parts.len() > 3 && shown(2, 1).chars().count() <= most {
        head = 2;
    }
    let mut grow_tail = true;
    loop {
        let (next_head, next_tail) = if grow_tail { (head, tail + 1) } else { (head + 1, tail) };
        let fits = next_head + next_tail < parts.len() && shown(next_head, next_tail).chars().count() <= most;
        if fits {
            (head, tail) = (next_head, next_tail);
        } else {
            let (other_head, other_tail) = if grow_tail { (head + 1, tail) } else { (head, tail + 1) };
            if other_head + other_tail >= parts.len() || shown(other_head, other_tail).chars().count() > most {
                break;
            }
            (head, tail) = (other_head, other_tail);
        }
        grow_tail = !grow_tail;
    }
    let cut = shown(head, tail);
    if cut.chars().count() < path.chars().count() { cut } else { path.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::middle_cut;

    #[test]
    fn a_long_folder_is_cut_in_its_middle_at_its_folders_edges() {
        let folder = "/private/var/folders/x7/k2m9q4h81n_5d0rlw3c6tj8g0000gn/T/run.kuvo.code/agents/mc4-work";
        assert_eq!(middle_cut(folder, 48), "/private/var/…/T/run.kuvo.code/agents/mc4-work");
        assert_eq!(middle_cut("/Users/sam/Projects/website", 48), "/Users/sam/Projects/website");
        assert_eq!(middle_cut("/a/very-long-folder-name-that-is-its-own-name-and-more", 20), "/a/very-long-folder-name-that-is-its-own-name-and-more");
        assert_eq!(middle_cut(r"C:\Users\sam\AppData\Local\Temp\run.kuvo.code\agents\mc4-work", 40), r"C:\Users\…\run.kuvo.code\agents\mc4-work");
    }
}
