//! The folder a permission asks for with its answer (where new projects go, while none is picked):
//! filled in with the one its computer offers, and changed by typing or, for this computer, picking.
use super::*;

impl AskCard {
    pub(super) fn folder_asked(&self) -> Option<&kuvo_box::asks::FolderAsked> {
        match self.shown()? {
            Ask::Permission(permission) => permission.folder.as_ref(),
            _ => None,
        }
    }

    pub(super) fn folder_field(&self, cx: &mut Context<Self>) -> Option<Entity<TextField>> {
        let asked = self.folder_asked()?.clone();
        Some(cx.new(|cx| {
            let mut field = TextField::new(cx).within("the folder").in_frame();
            field.set_text(asked.path, cx);
            field
        }))
    }

    /// `answer` with the folder as it's written; none, and the card says why, where it's empty.
    pub(super) fn with_folder(&mut self, answer: Answer, cx: &mut Context<Self>) -> Option<Answer> {
        let Some(field) = &self.folder else { return Some(answer) };
        if matches!(&answer, Answer::Permission { answer, .. } if answer == "reject") {
            return Some(answer);
        }
        let folder = field.read(cx).text().trim().to_owned();
        if folder.is_empty() {
            self.failed = Some("Pick a folder first.".into());
            self.failed_for = self.place.shown().map(str::to_owned);
            cx.notify();
            return None;
        }
        Some(answer.in_folder(folder))
    }

    pub(super) fn folder_row(&self, permission: &Permission, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (asked, field) = (permission.folder.as_ref()?, self.folder.as_ref()?);
        let mut input = kuvo_ui::TextInput::new(field).selector(self.named("ask-folder"));
        // (Another computer's folders can't be browsed from here.)
        if self.client.here() {
            input = input.trailing(
                Button::new("ask-folder-choose", "Choose…")
                    .size(ButtonSize::Small)
                    .disabled(self.answering.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
            );
        }
        let label = div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(asked.label.clone());
        Some(div().flex().flex_col().gap(space::S1).child(label).child(input).into_any_element())
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.folder.clone() else { return };
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.first() else { return };
            let path = path.to_string_lossy().into_owned();
            field.update(cx, |field, cx| field.set_text(path, cx));
        }));
    }
}
