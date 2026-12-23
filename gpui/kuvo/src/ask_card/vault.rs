//! Presentation of saved items. The owner supplies both the suggestion and
//! the available decisions. Picking a row never grants access by itself.
use super::*;
use kuvo_ui::{AskFrame, PickerItem, SearchField};

#[derive(Default)]
pub(super) enum Saved {
    #[default]
    Initial,
    Other,
    Search { search: Entity<TextField>, _changes: Subscription },
    Picked(String),
}

impl Saved {
    pub(super) fn search(&self) -> Option<&Entity<TextField>> {
        match self {
            Self::Search { search, .. } => Some(search),
            _ => None,
        }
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
                this.refocus = true;
            }
            cx.notify();
        });
        self.show_saved(Saved::Search { search, _changes: changes }, window, cx);
    }

    /// Whether it asks for what isn't saved yet, with the fields to give it.
    pub(super) fn entering(&self) -> bool {
        let Some(Ask::Vault(vault)) = self.shown() else { return false };
        self.key.is_some() && self.saved.search().is_none() && self.saved.selected(vault).is_none()
    }

    /// What the agent asks of the vault: an item to use or one it needs, its words, and its
    /// answers (an item it needs, given by name).
    pub(super) fn vault(&self, vault: &Vault, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let c = cx.theme().colors.clone();
        let offer = self.key_offer();
        let entry = self.key.as_ref().zip(offer.as_ref());
        let selected = self.saved.selected(vault).is_some();
        let mut shown = self.says();
        let title = match &self.saved {
            // (With no Vault on this computer, there are no fields here to add it with.)
            Saved::Initial if selected || entry.is_some() || offer.is_none() => &shown.title,
            Saved::Search { .. } | Saved::Picked(_) => &vault.title,
            _ => entry.map_or(&vault.title, |(_, offer)| &offer.form.title),
        };
        shown.title = title.clone();
        let mut frame = self.frame(&shown, window, cx);
        // The command it would run with them, its long lines wrapped (nothing to scroll to), folded
        // to its first lines as drawn with a button that shows it whole.
        if let Some(command) = &vault.command {
            let (id, whole) = (vault.id.clone(), self.whole_command.as_deref() == Some(vault.id.as_str()));
            let card = cx.entity().downgrade();
            frame = frame.part(
                OutputWell::new(SharedString::from(self.named(&format!("ask-command-{}", vault.id))), command.clone())
                    .wrapped(self.command_width.clone())
                    .whole(whole)
                    .on_toggle(move |_, cx| {
                        let id = id.clone();
                        card.update(cx, |card, cx| {
                            card.whole_command = (card.whole_command.as_deref() != Some(id.as_str())).then_some(id);
                            cx.notify();
                        }).ok();
                    }),
            );
        }
        if let Some(site) = &vault.site {
            frame = frame.part(Self::site(site));
        }
        if let Saved::Search { search, .. } = &self.saved {
            let rows = self.saved_rows(vault, search.read(cx).text().trim().to_lowercase(), cx);
            return frame
                .part(SearchField::new(self.named("ask-search"), search))
                .part(rows)
                .action(self.button("ask-cancel", "Cancel").ghost().on_click(cx.listener(|this, _, window, cx| this.show_saved(Saved::Other, window, cx))));
        }
        let choices = self.saved.choices(vault);
        let entering = entry.filter(|_| !selected).zip(choices.last());
        if entering.is_none() && let Some(note) = &vault.note {
            let selector = self.named("ask-note");
            frame = frame.part(div().debug_selector(move || selector).text_color(c.text_muted).child(note.clone()));
        }
        if let Some(((fields, offer), _)) = entering {
            frame = frame.part(fields.draw(&offer.form, self.answering.is_some(), cx));
        }
        let (said, trouble) = self.with_trouble(frame);
        frame = said;
        if !trouble && let Some(((fields, offer), _)) = entering {
            let words = fields.conflict(vault, cx).map_or(&offer.form.storage, |conflict| &conflict.notice);
            frame = frame.said(None, words.clone());
        }
        if !self.is_taken_back() && vault.choices.iter().any(|choice| choice.item.is_some()) {
            frame = frame.aside(self.saved_link(selected && entry.is_some(), cx));
        }
        match entering {
            Some(((fields, offer), reject)) => self.save_buttons(frame, fields, &offer.form, shown.no.as_deref().unwrap_or(&reject.title), cx),
            None => self.answers(frame, &choices, cx),
        }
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
        let label = if change { "Use a Different Item or Add a New One…" } else { "Use a Saved Item…" };
        self.button("ask-saved", label).ghost().label_color(cx.theme().colors.text_muted)
            .disabled(self.still())
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.presentation != presentation { return; }
                if change {
                    this.show_saved(Saved::Other, window, cx);
                } else {
                    this.search_saved(window, cx);
                }
            })).into_any_element()
    }
}
