//! Only the live Vault request owns these fields. None is a question draft.
use super::*;
use kuvo_ui::TextInput;
use kuvo_box::asks::{AddApiKey, AddItem, ItemKind, NewItem};

pub(super) struct KeyFields {
    value: Entity<TextField>,
    name: Entity<TextField>,
    site: Option<Entity<TextField>>,
    username: Option<Entity<TextField>>,
    editing: bool,
    _changes: Vec<Subscription>,
}

impl KeyFields {
    pub(super) fn new(entry: &AddItem, cx: &mut Context<AskCard>) -> Self {
        let offer = &entry.form;
        let value = cx.new(|cx| {
            let field = TextField::new(cx).in_frame().masked().without_history().placeholder(offer.placeholder.clone());
            match entry.kind {
                ItemKind::SshKey | ItemKind::Note | ItemKind::File => field.multi_line(1, 2),
                _ => field,
            }
        });
        let mut metadata = |label: &String| cx.new(|cx| TextField::new(cx).in_frame().without_history().placeholder(label.clone()));
        let site = entry.site_label.as_ref().map(&mut metadata);
        let username = entry.username_label.as_ref().map(metadata);
        let name = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame();
            field.set_text(offer.name.clone(), cx);
            field
        });
        let changes = [&value, &name].into_iter().chain(&site).chain(&username).map(|field| cx.subscribe(field, |_, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Changed) {
                cx.notify();
            }
        })).collect();
        Self { value, name, site, username, editing: offer.name.is_empty(), _changes: changes }
    }

    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        [&self.value, &self.name].into_iter().chain(&self.site).chain(&self.username)
            .any(|field| field.focus_handle(cx).is_focused(window))
    }

    pub(super) fn clear(&self, cx: &mut App) {
        self.value.update(cx, |field, cx| field.set_text("", cx));
    }

    fn ready(&self, cx: &App) -> bool {
        !self.name.read(cx).text().trim().is_empty() && !self.value.read(cx).text().trim().is_empty()
            && self.site.as_ref().is_none_or(|site| !site.read(cx).text().trim().is_empty())
    }

    pub(super) fn draw(&self, offer: &AddApiKey, reject: &str, busy: bool, cx: &mut Context<AskCard>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let name = self.name.read(cx).text().trim().to_owned();
        let mut label = div().flex().min_w_0().items_center().gap(space::S1)
            .text_ui(TypeSize::Small).text_color(c.text_muted).child(offer.save_as.clone());
        if self.editing {
            label = label
                .child(div().min_w_0().flex_1().child(TextInput::new(&self.name).selector("ask-key-name")))
                .child(Button::new("ask-key-done", offer.done.clone()).size(ButtonSize::Small).ghost().label_color(c.accent_text)
                    .disabled(busy || name.is_empty()).on_click(cx.listener(|card, _, window, cx| {
                        if let Some(fields) = &mut card.key {
                            fields.editing = false;
                            window.focus(&fields.value.focus_handle(cx), cx);
                            cx.notify();
                        }
                    })));
        } else {
            label = label
                .child(div().min_w_0().truncate().medium().text_color(c.text).child(name))
                .child(Button::new("ask-key-rename", offer.rename.clone()).size(ButtonSize::Small).ghost().label_color(c.accent_text)
                    .disabled(busy).on_click(cx.listener(|card, _, window, cx| {
                        if let Some(fields) = &mut card.key {
                            fields.editing = true;
                            window.focus(&fields.name.focus_handle(cx), cx);
                            cx.notify();
                        }
                    })));
        }
        div().flex().flex_col().gap(space::S2)
            .when_some(self.site.as_ref(), |row, field| row.child(TextInput::new(field).selector("ask-item-site")))
            .when_some(self.username.as_ref(), |row, field| row.child(TextInput::new(field).selector("ask-item-username")))
            .child(TextInput::new(&self.value).icon(IconName::Lock, cx).selector("ask-key-value"))
            .child(div().flex().flex_wrap().items_end().justify_between().gap(space::S2)
                .child(div().min_w_0().flex_auto().flex().flex_col().child(label)
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(offer.storage.clone())))
                .child(div().flex().flex_wrap().justify_end().gap(space::S2)
                    .child(Button::new("ask-choice-reject", reject.to_owned()).outlined().disabled(busy)
                        .on_click(cx.listener(|card, _, _, cx| card.answer(Answer::permission("reject", None), cx))))
                    .child(Button::new("ask-key-save", offer.save.clone()).primary().disabled(busy || !self.ready(cx))
                        .on_click(cx.listener(|card, _, _, cx| card.save_key(cx))))))
            .into_any_element()
    }
}

impl AskCard {
    fn save_key(&mut self, cx: &mut Context<Self>) {
        let (Some(fields), Some(Ask::Vault(vault))) = (&self.key, self.shown()) else { return };
        if self.answering.is_some() || !fields.ready(cx) {
            return;
        }
        let Some(offer) = vault.entry() else { return };
        let id = vault.id.clone();
        let session = vault.session.clone();
        let client = self.client.clone();
        let name = fields.name.read(cx).text().trim().to_owned();
        let site = fields.site.as_ref().map(|field| field.read(cx).text().trim().to_owned()).or_else(|| vault.site.clone());
        let username = fields.username.as_ref().map(|field| field.read(cx).text().trim().to_owned());
        let value = fields.value.update(cx, |field, cx| field.take_text(cx));
        self.failed = None;
        self.answering = Some(id.clone());
        cx.notify();
        let ask = id.clone();
        let job = cx.background_executor().spawn(async move {
            client.save_requested_item(&session, &id, offer, NewItem { name, value, site, username })
        });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |card, cx| {
                card.answering = None;
                match result {
                    Ok(()) => card.drop_ask(&ask, cx),
                    Err(why) => {
                        card.failed = Some(why);
                        card.failed_for = Some(ask);
                    }
                }
                cx.notify();
            }).ok();
        }));
    }
}
