//! Presentation of saved items. The owner supplies both the suggestion and
//! the available decisions. Picking a row never grants access by itself.
use super::*;
use kuvo_ui::{PickerItem, SearchField};

#[derive(Default)]
pub(super) enum Saved {
    #[default]
    Initial,
    Other,
    Search { search: Entity<TextField>, _changes: Subscription },
    Picked(String),
}

impl Saved {
    pub(super) fn searching(&self) -> bool {
        matches!(self, Self::Search { .. })
    }

    fn selected<'a>(&'a self, vault: &'a Vault) -> Option<&'a str> {
        let id = match self {
            Self::Initial => vault.suggested_item.as_deref()?,
            Self::Picked(id) => id,
            _ => return None,
        };
        vault.choices.iter().any(|choice| choice.item.as_deref() == Some(id)).then_some(id)
    }

    // Clicks and number keys must index the very same visible answers.
    pub(super) fn choices(&self, vault: &Vault) -> Vec<Choice> {
        if vault.need != "item" {
            return offered(&vault.choices);
        }
        let selected = self.selected(vault);
        vault.choices.iter().filter(|choice| choice.item.is_none() || choice.item.as_deref() == selected).cloned().collect()
    }
}

impl AskCard {
    fn show_saved(&mut self, saved: Saved, window: &mut Window, cx: &mut Context<Self>) {
        self.presentation = self.presentation.wrapping_add(1);
        self.quiet_since = Some(cx.background_executor().now());
        match &saved {
            Saved::Search { search, .. } => window.focus(&search.focus_handle(cx), cx),
            _ => window.focus(&self.focus, cx),
        }
        self.saved = saved;
        cx.notify();
    }

    fn search_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search Vault").without_history());
        let changes = cx.subscribe(&search, |this, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Cancel) {
                this.presentation = this.presentation.wrapping_add(1);
                this.quiet_since = Some(cx.background_executor().now());
                this.saved = Saved::Other;
            }
            cx.notify();
        });
        self.show_saved(Saved::Search { search, _changes: changes }, window, cx);
    }

    /// What the agent asks of the vault: an item to use or one it needs, its words, and its
    /// answers (an item it needs, given by name).
    pub(super) fn vault(&self, vault: &Vault, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let offer = self.key_offer();
        let entry = self.key.as_ref().zip(offer.as_ref());
        let selected = self.saved.selected(vault).is_some();
        let title = match &self.saved {
            Saved::Initial if selected => vault.suggested_title.as_ref().unwrap_or(&vault.title),
            Saved::Search { .. } | Saved::Picked(_) => &vault.title,
            _ => entry.map_or(&vault.title, |(_, offer)| &offer.form.title),
        };
        let mut parts = vec![self.header(IconName::Shield, title.clone().into(), false, cx)];
        if let Some(message) = vault.message.as_ref().filter(|message| !message.trim().is_empty()) {
            parts.push(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(message.clone()).into_any_element());
        }
        if let Some(site) = &vault.site {
            parts.push(div().flex().gap(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child("For").child(div().text_mono(TypeSize::Caption).child(site.clone())).into_any_element());
        }
        let mut body = Vec::new();
        // The command it would run with them, its long lines wrapped (nothing to scroll to), folded
        // to its first lines as drawn with a button that shows it whole.
        if let Some(command) = &vault.command {
            let (id, whole) = (vault.id.clone(), self.whole_command.as_deref() == Some(vault.id.as_str()));
            let card = cx.entity().downgrade();
            body.push(
                OutputWell::new(SharedString::from(format!("ask-command-{}", vault.id)), command.clone())
                    .wrapped(self.command_width.clone())
                    .whole(whole)
                    .on_toggle(move |_, cx| {
                        let id = id.clone();
                        card.update(cx, |card, cx| {
                            card.whole_command = (card.whole_command.as_deref() != Some(id.as_str())).then_some(id);
                            cx.notify();
                        }).ok();
                    })
                    .into_any_element(),
            );
        }
        if let Saved::Search { search, .. } = &self.saved {
            parts.push(div().flex().items_center().gap(space::S2)
                .child(div().min_w_0().flex_1().child(SearchField::new(self.named("ask-search"), search)))
                .child(Button::new(SharedString::from(self.named("ask-cancel")), "Cancel").size(ButtonSize::Small).ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.show_saved(Saved::Other, window, cx))))
                .into_any_element());
            body.push(self.saved_rows(vault, search.read(cx).text().trim().to_lowercase(), cx));
        } else {
            let choices = self.saved.choices(vault);
            if !selected && let Some((fields, offer)) = entry && let Some(reject) = choices.last() {
                body.push(fields.draw(&offer.form, &reject.title, self.answering.is_some(), cx));
            } else {
                if let Some(note) = &vault.note {
                    body.push(div().debug_selector({ let note = self.named("ask-note"); move || note }).text_ui(TypeSize::Small).text_color(c.text_muted).child(note.clone()).into_any_element());
                }
                if !choices.is_empty() {
                    body.push(self.choice_rows(&choices, cx));
                }
            }
            if vault.choices.iter().any(|choice| choice.item.is_some()) {
                body.push(self.saved_link(selected && entry.is_some(), cx));
            }
        }
        if let Some(why) = self.failure() {
            body.push(why.into_any_element());
        }
        if !body.is_empty() {
            parts.push(div().id(("vault-body", self.presentation)).min_h_0().overflow_y_scroll()
                .child(div().flex().flex_col().gap(space::S3).children(body)).into_any_element());
        }
        parts
    }

    fn saved_rows(&self, vault: &Vault, query: String, cx: &mut Context<Self>) -> AnyElement {
        let presentation = self.presentation;
        let mut rows = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for choice in &vault.choices {
            let Some(id) = &choice.item else { continue };
            let name = choice.named.as_ref().unwrap_or(id);
            if !seen.insert(id) || !name.to_lowercase().contains(&query) { continue; }
            let item = id.clone();
            rows.push(PickerItem::new(self.named(&format!("ask-item-{id}")), name.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.presentation == presentation {
                        this.show_saved(Saved::Picked(item.clone()), window, cx);
                    }
                })));
        }
        if rows.is_empty() {
            kuvo_ui::Empty::new("ask-no-match", "No matching items").dense().into_any_element()
        } else {
            div().flex().flex_col().children(rows).into_any_element()
        }
    }

    fn saved_link(&self, change: bool, cx: &mut Context<Self>) -> AnyElement {
        let presentation = self.presentation;
        let c = cx.theme().colors.clone();
        let label = if change { "Use a Different Item or Add a New One…" } else { "Use a Saved Item…" };
        div().flex().child(Button::new(SharedString::from(self.named("ask-saved")), label)
            .size(ButtonSize::Small).ghost().label_color(c.accent_text)
            .disabled(self.answering.is_some())
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.presentation != presentation { return; }
                if change {
                    this.show_saved(Saved::Other, window, cx);
                } else {
                    this.search_saved(window, cx);
                }
            }))).into_any_element()
    }
}
