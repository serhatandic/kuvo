//! Only the live Vault request owns these fields. None is a question draft.
use super::*;
use kuvo_ui::{AskFrame, TextInput};
use kuvo_box::asks::{AddApiKey, AddItem, ItemKind, NewItem, SaveConflict, SaveError, SaveMode, Vault};

pub(super) struct KeyFields {
    value: Entity<TextField>,
    name: Entity<TextField>,
    site: Option<Entity<TextField>>,
    username: Option<Entity<TextField>>,
    editing: bool,
    conflict: Option<SaveConflict>,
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
        let changes = [&value, &name].into_iter().chain(&site).chain(&username).map(|field| cx.subscribe(field, |card, _, event: &TextFieldEvent, cx| {
            match event {
                TextFieldEvent::Changed => cx.notify(),
                TextFieldEvent::Cancel => card.fold(cx),
                TextFieldEvent::Submit(_) => card.key_entered(cx),
            }
        })).collect();
        Self { value, name, site, username, conflict: None, editing: offer.name.is_empty(), _changes: changes }
    }

    /// The first field there is something to write in.
    pub(super) fn first(&self, cx: &App) -> FocusHandle {
        self.site.as_ref().or(self.username.as_ref()).unwrap_or(&self.value).focus_handle(cx)
    }

    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        [&self.value, &self.name].into_iter().chain(&self.site).chain(&self.username)
            .any(|field| field.focus_handle(cx).is_focused(window))
    }

    /// What was known of a taken name, before its card says something newer.
    pub(super) fn forget_conflict(&mut self) {
        self.conflict = None;
    }

    pub(super) fn clear(&self, cx: &mut App) {
        self.value.update(cx, |field, cx| field.set_text("", cx));
    }

    /// What else has the name it would be saved under, as far as is known.
    pub(super) fn conflict<'a>(&'a self, vault: &'a Vault, cx: &App) -> Option<&'a SaveConflict> {
        if self.editing { return None; }
        let name = self.name.read(cx).text().trim();
        self.conflict.iter().chain(&vault.save_conflict).find(|c| c.name == name)
    }

    fn ready(&self, cx: &App) -> bool {
        !self.name.read(cx).text().trim().is_empty() && !self.value.read(cx).text().trim().is_empty()
            && self.site.as_ref().is_none_or(|site| !site.read(cx).text().trim().is_empty())
    }

    /// What's asked for, in its own fields, and under them what it's saved as.
    pub(super) fn draw(&self, offer: &AddApiKey, busy: bool, cx: &mut Context<AskCard>) -> AnyElement {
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
            .child(label)
            .into_any_element()
    }
}

impl AskCard {
    /// What's saved, typed in, and what the person does next (for pictures).
    #[cfg(feature = "shots")]
    pub fn save_example(&mut self, then: &str, cx: &mut Context<Self>) {
        let Some(id) = self.place.shown().map(str::to_owned) else { return };
        let Some(fields) = &mut self.key else { return };
        fields.value.update(cx, |field, cx| field.set_text("example for shots", cx));
        fields.editing = then == "renaming";
        match then {
            "refused" | "untold" => self.save_key(&id, None, cx),
            "saving" => (self.pressed, self.answering) = (Some("ask-key-save".into()), Some(id)),
            _ => {}
        }
    }

    /// Return in one of its fields: the name is done, or it's saved. Never where that gives the
    /// item to someone, or while a taken name is still to be decided.
    fn key_entered(&mut self, cx: &mut Context<Self>) {
        let (Some(fields), Some(Ask::Vault(vault))) = (&mut self.key, self.asks.iter().find(|ask| Some(ask.id()) == self.place.shown())) else { return };
        if vault.save_item.is_none() || self.answering.is_some() { return; }
        if fields.editing {
            fields.editing = fields.name.read(cx).text().trim().is_empty();
            self.refocus = !fields.editing;
            cx.notify();
        } else if fields.conflict(vault, cx).is_none() && self.takes_keys(cx) {
            let id = vault.id.clone();
            self.save_key(&id, None, cx);
        }
    }

    pub(super) fn save_buttons(&self, frame: AskFrame, fields: &KeyFields, offer: &AddApiKey, reject: &str, cx: &mut Context<Self>) -> AskFrame {
        if self.is_taken_back() { return self.closes(frame, cx); }
        let (busy, rests) = (self.answering.is_some(), self.rests());
        let rejecting = busy && self.pressed.as_deref() == Some("ask-choice-reject");
        let mut frame = frame
            .action(self.button("ask-choice-reject", reject.to_owned()).ghost().loading(rejecting).in_place().disabled(rests || busy && !rejecting)
                .on_click(cx.listener(|card, _, _, cx| {
                    card.pressed = Some("ask-choice-reject".into());
                    card.answer(Answer::permission("reject", None), cx);
                })));
        let Some(Ask::Vault(vault)) = self.shown() else { return frame };
        let ready = fields.ready(cx) && !(vault.save_item.is_some() && fields.editing);
        let conflict = fields.conflict(vault, cx);
        let id = vault.id.clone();
        if let Some(taken) = conflict && let Some(stamp) = taken.replace.clone() {
            let id = id.clone();
            let replacing = busy && self.pressed.as_deref() == Some("ask-key-replace");
            frame = frame.action(self.button("ask-key-replace", taken.replace_title.clone())
                .loading(replacing).in_place().disabled(rests || busy && !replacing || !busy && !ready)
                .on_click(cx.listener(move |card, _, _, cx| card.save_key(&id, Some(&stamp), cx))));
        }
        let label = conflict.map_or(&offer.save, |taken| &taken.keep_both);
        let saving = busy && self.pressed.as_deref() == Some("ask-key-save");
        frame.action(self.button("ask-key-save", label.clone()).primary().loading(saving).in_place().disabled(rests || busy && !saving || !busy && !ready)
                .on_click(cx.listener(move |card, _, _, cx| card.save_key(&id, None, cx))))
    }

    /// The fields of `ask`, also while another is looked at.
    fn fields_of(&mut self, ask: &str) -> Option<&mut KeyFields> {
        if self.place.shown() == Some(ask) { return self.key.as_mut(); }
        self.held.iter_mut().find(|(held, _)| held.id() == ask)?.1.key.as_mut()
    }

    fn save_key(&mut self, shown: &str, replace: Option<&str>, cx: &mut Context<Self>) {
        let (Some(fields), Some(Ask::Vault(vault))) = (&self.key, self.shown()) else { return };
        if vault.id != shown || self.still() || !fields.ready(cx) {
            return;
        }
        let Some(offer) = vault.entry() else { return };
        let id = vault.id.clone();
        let session = vault.session.clone();
        let client = self.client.clone();
        let mut name = fields.name.read(cx).text().trim().to_owned();
        let mode = if let Some(stamp) = replace {
            // (Only the version the person was told of when they chose Replace.)
            if vault.save_item.is_none() || fields.conflict(vault, cx).and_then(|c| c.replace.as_deref()) != Some(stamp) { return; }
            SaveMode::Replace(stamp.to_owned())
        } else if vault.save_item.is_none() {
            SaveMode::GiveOnce
        } else {
            if let Some(conflict) = fields.conflict(vault, cx) { name.clone_from(&conflict.copy); }
            SaveMode::Save
        };
        let site = fields.site.as_ref().map(|field| field.read(cx).text().trim().to_owned()).or_else(|| vault.site.clone());
        let username = fields.username.as_ref().map(|field| field.read(cx).text().trim().to_owned());
        // (What's only saved stays in its field until it is: a taken name or a wrong paste is put
        // right there.)
        let value = if vault.save_item.is_some() { fields.value.read(cx).text().to_owned() }
            else { fields.value.update(cx, |field, cx| field.take_text(cx)) };
        let (tried, replaces) = (vault.save_item.is_some().then(|| name.clone()), replace.is_some());
        self.pressed = Some(if replace.is_some() { "ask-key-replace" } else { "ask-key-save" }.into());
        self.failed = None;
        self.answering = Some(id.clone());
        self.refocus = true;
        cx.notify();
        let ask = id.clone();
        let job = cx.background_executor().spawn(async move {
            client.save_requested_item(&session, &id, offer, NewItem { mode, name, value, site, username })
        });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |card, cx| {
                card.answering = None;
                // (Back to the field, for the way on from what's said.)
                card.refocus = true;
                match result {
                    Ok(()) => card.drop_ask(&ask, cx),
                    Err(SaveError::Taken(taken)) => {
                        if let Some(fields) = card.fields_of(&ask) {
                            fields.name.update(cx, |field, cx| field.set_text(taken.name.clone(), cx));
                            fields.conflict = Some(taken);
                        }
                    }
                    Err(SaveError::Untold(why)) => {
                        if let Some(fields) = card.fields_of(&ask) { fields.clear(cx); }
                        card.untold.push(Untold { ask, words: why, closed: false });
                    }
                    Err(SaveError::Failed(why)) => {
                        // (Under the name it was tried with: if it did arrive, that one's taken now.)
                        if let (Some(tried), Some(fields)) = (tried, card.fields_of(&ask)) {
                            fields.name.update(cx, |field, cx| field.set_text(tried, cx));
                            if replaces { fields.conflict = None; }
                        }
                        card.failed = Some(why.into());
                        card.failed_for = Some(ask);
                    }
                }
                cx.notify();
            }).ok();
        }));
    }
}
