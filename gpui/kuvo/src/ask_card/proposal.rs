//! What an agent proposes, for the person to say yes to: every text is a field, changed where it's
//! read. A change shows only the lines that differ first, with all of the text behind Edit Text.
//! What the person changed is kept as they write, and stays through anything that goes wrong.
use super::*;
use crate::proposal;
use kuvo_box::asks::{Proposal, Proposed, ProposedStyle};

pub(super) struct Proposing {
    fields: Vec<Text>,
    /// Whether all of the texts show, where only what differs did first.
    whole: bool,
    /// The changes whose lines show beyond their first.
    unfolded: std::collections::HashSet<String>,
    /// Whether the answer on its way is the yes.
    yes: bool,
    /// The text the last refusal was about.
    refused: Option<String>,
    /// Where the keyboard goes as it's drawn next: a text, or (none) the card itself.
    focus: Option<Option<String>>,
}

struct Text {
    key: String,
    /// As its box has it: what the person's is told from.
    told: String,
    field: Entity<TextField>,
    _changes: Subscription,
}

impl Proposing {
    fn edited(&self, cx: &App) -> serde_json::Map<String, serde_json::Value> {
        self.fields.iter().filter_map(|text| {
            let now = text.field.read(cx).text();
            (now != text.told).then(|| (text.key.clone(), now.into()))
        }).collect()
    }

    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.fields.iter().any(|text| text.field.focus_handle(cx).is_focused(window))
    }

    fn field(&self, key: &str) -> Option<&Entity<TextField>> {
        self.fields.iter().find(|text| text.key == key).map(|text| &text.field)
    }
}

/// Which proposal this is, for what the person wrote in it: the same while only what's around it
/// has changed, and another once the agent proposes it again.
pub(super) fn prefix(scope: &str, ask: &Ask) -> Option<String> {
    let Ask::Other { id, session, group, proposal: Some(proposal), .. } = ask else { return None };
    let identity = serde_json::to_vec(&(session, id, group, proposal.revision())).expect("strings");
    Some(format!("{scope}{:x}:", Sha256::digest(identity)))
}

fn editable(proposal: &Proposal) -> impl Iterator<Item = &Proposed> {
    proposal.changes.iter().filter(|change| change.editable)
}

impl AskCard {
    pub(super) fn proposal(&self) -> Option<&Proposal> {
        match self.shown()? {
            Ask::Other { proposal, .. } => proposal.as_deref(),
            _ => None,
        }
    }

    /// The proposals that wait here.
    pub fn open_proposals(&self) -> std::collections::HashSet<String> {
        self.asks.iter().filter(|ask| matches!(ask, Ask::Other { proposal: Some(_), .. })).map(|ask| ask.id().to_owned()).collect()
    }

    /// The card shown's fields, with what was written in them before.
    pub(super) fn proposing(&self, cx: &mut Context<Self>) -> Option<Proposing> {
        let proposal = self.proposal()?.clone();
        let kept = self.scope.as_ref().and_then(|_| self.shown_prefix()).map(str::to_owned);
        let mut whole = false;
        let fields = editable(&proposal).map(|change| {
            let told = change.now.clone().unwrap_or_default();
            let written = kept.as_ref().and_then(|prefix| crate::unsent::words(&format!("{prefix}{}", change.key), cx));
            whole |= written.is_some();
            let shown = written.unwrap_or_else(|| told.clone());
            let field = cx.new(|cx| {
                let field = TextField::new(cx).within(change.title.clone()).inline().counted_by_owner();
                let mut field = match change.style {
                    ProposedStyle::Title => field.medium().placeholder("Name"),
                    ProposedStyle::Line => field.sized(TypeSize::Small),
                    _ => field.sized(TypeSize::Small).multi_line(1, usize::MAX).submits_on_enter(false),
                };
                field.set_text_at_start(shown, cx);
                field
            });
            let key = change.key.clone();
            let changes = cx.subscribe(&field, move |this: &mut AskCard, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => this.text_changed(&key, cx),
                TextFieldEvent::Submit(_) | TextFieldEvent::Cancel => {
                    if let Some(proposing) = &mut this.proposing { proposing.focus = Some(None); }
                    cx.notify();
                }
            });
            Text { key: change.key.clone(), told, field, _changes: changes }
        }).collect();
        Some(Proposing { fields, whole, unfolded: Default::default(), yes: false, refused: None, focus: None })
    }

    fn text_changed(&mut self, key: &str, cx: &mut Context<Self>) {
        let kept = self.scope.as_ref().and_then(|_| self.shown_prefix()).map(str::to_owned);
        let Some(proposing) = &mut self.proposing else { return };
        let Some(text) = proposing.fields.iter().find(|text| text.key == key) else { return };
        let written = text.field.read(cx).text().to_owned();
        if let Some(prefix) = kept {
            let words = if written == text.told { "" } else { written.as_str() };
            crate::unsent::keep_words(format!("{prefix}{key}"), words, cx);
        }
        // What was wrong with it was said of what it said before.
        if proposing.refused.as_deref() == Some(key) {
            proposing.refused = None;
            self.failed = None;
            text.field.update(cx, |field, cx| field.set_error(None, cx));
        }
        cx.notify();
    }

    /// The same proposal, as things are now: a text the person hasn't touched follows.
    pub(super) fn proposal_told(&mut self, old: Option<&Proposal>, cx: &mut Context<Self>) {
        let Some(proposal) = self.proposal().cloned() else { return };
        if old == Some(&proposal) {
            return;
        }
        let Some(proposing) = &mut self.proposing else { return };
        if !editable(&proposal).map(|change| &change.key).eq(proposing.fields.iter().map(|text| &text.key)) {
            self.proposing = self.proposing(cx);
        } else {
            for (text, change) in proposing.fields.iter_mut().zip(editable(&proposal)) {
                let now = change.now.clone().unwrap_or_default();
                let was = std::mem::replace(&mut text.told, now.clone());
                if was != now && text.field.read(cx).text() == was {
                    text.field.update(cx, |field, cx| field.set_text_at_start(now, cx));
                }
            }
        }
        // (The card says itself what has changed.)
        if old.is_some_and(|old| old.version != proposal.version) && self.answering.is_none() {
            self.failed = None;
        }
    }

    /// The field of one of its texts.
    pub fn proposed_field(&self, key: &str) -> Option<Entity<TextField>> {
        self.proposing.as_ref()?.field(key).cloned()
    }

    /// All of its texts, where only what differs showed.
    pub fn edit_proposal(&mut self, cx: &mut Context<Self>) {
        let to = self.proposal().and_then(|proposal| proposal.changes.iter().find(|change| change.editable && !change.same)).map(|change| change.key.clone());
        let Some(proposing) = &mut self.proposing else { return };
        proposing.whole = true;
        proposing.focus = Some(to);
        cx.notify();
    }

    pub fn accept_proposal(&mut self, cx: &mut Context<Self>) {
        if self.still() { return; }
        let (Some(proposal), Some(proposing)) = (self.proposal().cloned(), &mut self.proposing) else { return };
        if proposal.accept.is_none() {
            return;
        }
        let edited = proposing.edited(cx);
        if proposal.by_hand.is_some() && edited.is_empty() {
            return;
        }
        proposing.yes = true;
        self.answer(Answer::accept(&proposal.version, edited), cx);
        self.proposal_answering(cx);
    }

    pub fn turn_down_proposal(&mut self, cx: &mut Context<Self>) {
        if self.still() { return; }
        let (Some(version), Some(proposing)) = (self.proposal().map(|proposal| proposal.version.clone()), &mut self.proposing) else { return };
        proposing.yes = false;
        self.answer(Answer::turn_down(&version), cx);
        self.proposal_answering(cx);
    }

    /// Its texts can't change while an answer with them is on its way.
    pub(super) fn proposal_answering(&mut self, cx: &mut Context<Self>) {
        let busy = self.answering.is_some();
        for text in self.proposing.iter().flat_map(|proposing| &proposing.fields) {
            text.field.update(cx, |field, cx| field.set_read_only(busy, cx));
        }
    }

    /// Why its answer couldn't be carried out, in its box's words; one about a text puts the
    /// person there.
    pub(super) fn proposal_refused(&mut self, error: &kuvo_box::Error, cx: &mut Context<Self>) {
        self.proposal_answering(cx);
        let Some(refusal) = error.refusal() else { return };
        self.failed = Some(refusal.message.clone().into());
        let Some(proposing) = &mut self.proposing else { return };
        let Some(key) = refusal.field.clone() else { return };
        let Some(field) = proposing.field(&key).cloned() else { return };
        field.update(cx, |field, cx| {
            field.set_error(Some(refusal.message.clone().into()), cx);
            field.select_range(0..field.text().len(), cx);
        });
        proposing.whole = true;
        proposing.refused = Some(key.clone());
        proposing.focus = Some(Some(key));
    }

    pub(super) fn proposal_card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let proposal = self.proposal()?.clone();
        let says = self.says();
        let title = says.title.clone();
        let failed = self.failure().is_some();
        let (busy, rests) = (self.answering.is_some(), self.rests());
        let presentation = self.presentation;
        let proposing = self.proposing.as_mut()?;
        if let Some(wanted) = proposing.focus.take() {
            let handle = wanted.and_then(|key| proposing.field(&key).map(|field| field.focus_handle(cx))).unwrap_or_else(|| self.focus.clone());
            window.focus(&handle, cx);
        }
        let proposing = self.proposing.as_ref()?;
        let edited = !proposing.edited(cx).is_empty();
        let whole = proposing.whole || proposal.edit.is_none();
        let room = window.viewport_size().height * draw::SHARE;
        for text in &proposing.fields {
            text.field.update(cx, |field, _| field.set_editor_height((room - px(130.)).max(px(100.)), false));
        }

        let named = |part: &str| self.named(part);
        let field_of = |change: &Proposed| {
            let field = proposing.field(&change.key).filter(|_| whole)?.clone();
            let selector = named(&format!("proposal-{}", change.key));
            Some(div().w_full().debug_selector(move || selector).child(field).into_any_element())
        };
        let head = proposal.changes.iter().find(|change| change.style == ProposedStyle::Title).and_then(field_of).unwrap_or_else(|| div().child(title).into_any_element());
        let mut card = self.framed("proposal", head, &says, window, cx);
        let shown: Vec<&Proposed> = proposal.changes.iter().filter(|change| whole || !change.same).collect();
        let bands = shown.iter().filter(|change| change.style == ProposedStyle::Diff).count();
        for change in shown {
            if let Some(field) = field_of(change) {
                card = match change.style {
                    ProposedStyle::Title => card,
                    ProposedStyle::Markdown => card.text(field),
                    ProposedStyle::Diff if change.now.as_deref().is_some_and(|now| now.contains('\n')) && !change.key.starts_with("file:") => card.text(field),
                    _ => card.labelled(change.title.clone(), field),
                };
                continue;
            }
            if let Some((bot, faces)) = change.bot.as_deref().zip(self.faces.as_ref()) {
                let id = self.named(&format!("proposal-{}", change.key));
                let row = kuvo_ui::AskRow::new(id, faces(bot, px(20.)), change.title.clone(), change.now.clone().unwrap_or_default());
                card = card.row(match change.small.clone() {
                    Some(small) => row.small(small),
                    None => row,
                });
                continue;
            }
            let view = cx.entity().downgrade();
            let key = change.key.clone();
            let lines = proposal::Lines {
                id: self.named(&format!("proposal-{}", change.key)).into(),
                titled: bands > 1,
                whole: proposing.unfolded.contains(&change.key),
                toggle: Rc::new(move |_, cx| {
                    view.update(cx, |this: &mut AskCard, cx| {
                        let Some(proposing) = &mut this.proposing else { return };
                        if !proposing.unfolded.remove(&key) {
                            proposing.unfolded.insert(key.clone());
                        }
                        cx.notify();
                    }).ok();
                }),
            };
            card = proposal::part(card, change, lines, cx);
        }

        // What went wrong comes first, then what has changed, then what a yes means.
        let trouble;
        (card, trouble) = self.with_trouble(card);
        if self.is_taken_back() { return Some(self.closes(card, cx).into_any_element()); }
        if !trouble {
            if let Some(note) = proposal.note.clone() {
                card = card.said(Some(kuvo_ui::Tone::Warning), note);
            }
            if let Some(warning) = proposal.warning.clone().filter(|_| proposal.by_hand.is_none() || edited) {
                card = card.said(None, warning);
            } else if let Some(by_hand) = proposal.by_hand.clone().filter(|_| edited) {
                card = card.said(None, by_hand);
            } else if let Some(note) = says.note.clone() {
                card = card.said(None, note);
            }
        }
        let button = |id: &str, label: String| self.button(id, label);
        let placed = |id: &str, button: Button| {
            let selector = self.named(id);
            div().debug_selector(move || selector).child(button)
        };
        if let Some(reject) = proposal.reject.clone() {
            card = card.action(placed("proposal-reject", button("proposal-reject", reject).ghost().loading(busy && !proposing.yes).in_place().disabled(rests || busy && proposing.yes).on_click(cx.listener(move |this, _, _, cx| {
                if this.presentation == presentation { this.turn_down_proposal(cx); }
            }))));
        }
        if let Some(edit) = proposal.edit.clone().filter(|_| !whole) {
            card = card.action(placed("proposal-edit", button("proposal-edit", edit).outlined().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.edit_proposal(cx)))));
        }
        if let Some(accept) = proposal.accept.clone().filter(|_| proposal.by_hand.is_none() || edited || busy) {
            let label = if failed && proposing.yes && proposing.refused.is_none() { "Try Again".to_owned() } else { accept };
            let yes = button("proposal-accept", label);
            let yes = if proposal.destructive { yes.destructive() } else { yes.primary() };
            card = card.action(placed("proposal-accept", yes.loading(busy && proposing.yes).in_place().disabled(rests || busy && !proposing.yes).on_click(cx.listener(move |this, _, _, cx| {
                if this.presentation == presentation { this.accept_proposal(cx); }
            }))));
        }
        Some(card.into_any_element())
    }
}
