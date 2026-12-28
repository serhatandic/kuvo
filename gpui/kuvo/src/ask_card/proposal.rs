//! What an agent proposes, for the person to say yes to: every text is a field, changed where it's
//! read. A change shows only the lines that differ first, with all of the text behind Edit Text.
//! What the person changed is kept as they write, and stays through anything that goes wrong.
use super::*;
use crate::proposal;
use kuvo_box::asks::{Proposal, Proposed, ProposedRow, ProposedStyle};

/// The face of the bot a card is about.
pub(super) const FACE: gpui::Pixels = px(40.);

pub(super) struct Proposing {
    ask: String,
    fields: Vec<Text>,
    /// Whether all of it shows, where the start of its texts and its first facts did.
    open: bool,
    /// The person has looked at what's different: it isn't washed any more.
    seen: bool,
    /// Whether all of the texts show, where only what differs did first.
    whole: bool,
    /// The row that's opened, of a card with several.
    row: Option<String>,
    /// The rows the person left out.
    out: std::collections::HashSet<String>,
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

    /// The rows a yes is for.
    fn picked(&self, proposal: &Proposal) -> Vec<String> {
        proposal.rows.iter().filter(|row| row.picked.is_some() && !self.out.contains(&row.id)).map(|row| row.id.clone()).collect()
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

fn editable(proposal: &Proposal) -> Vec<Proposed> {
    proposal.texts().into_iter().filter(|change| change.editable).collect()
}

/// The words of the yes, for as many as the person left in.
fn accept_of(proposal: &Proposal, proposing: &Proposing) -> Option<String> {
    let accept = proposal.accept.clone()?;
    let many = proposing.picked(proposal).len();
    Some(proposal.accepts.get(many.max(1) - 1).cloned().unwrap_or(accept))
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
        let ask = self.shown()?.id().to_owned();
        // (Proposed again, it's the same card, as open as it was.)
        let open = self.proposing.as_ref().is_some_and(|before| before.ask == ask && before.open);
        let kept = self.scope.as_ref().and_then(|_| self.shown_prefix()).map(str::to_owned);
        let mut whole = false;
        let again = self.proposing.as_ref().filter(|before| before.ask == ask);
        let row = again.and_then(|before| before.row.clone()).filter(|id| proposal.rows.iter().any(|row| row.id == *id));
        let out = proposal.rows.iter().filter(|row| again.map_or(row.picked == Some(false), |before| before.out.contains(&row.id))).map(|row| row.id.clone()).collect();
        let fields = editable(&proposal).into_iter().map(|change| {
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
        Some(Proposing { ask, fields, open, row, out, seen: false, whole, unfolded: Default::default(), yes: false, refused: None, focus: None })
    }

    fn text_changed(&mut self, key: &str, cx: &mut Context<Self>) {
        let kept = self.scope.as_ref().and_then(|_| self.shown_prefix()).map(str::to_owned);
        let Some(proposing) = &mut self.proposing else { return };
        let Some(text) = proposing.fields.iter().find(|text| text.key == key) else { return };
        proposing.seen = true;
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
        let texts = editable(&proposal);
        if !texts.iter().map(|change| &change.key).eq(proposing.fields.iter().map(|text| &text.key)) {
            self.proposing = self.proposing(cx);
        } else {
            for (text, change) in proposing.fields.iter_mut().zip(&texts) {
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

    /// All of it, or its start again. `to`: the text the person pressed, to write in.
    pub fn open_proposal(&mut self, open: bool, to: Option<&str>, cx: &mut Context<Self>) {
        let Some(proposing) = &mut self.proposing else { return };
        proposing.open = open;
        if let Some(key) = to { proposing.focus = Some(Some(key.to_owned())); }
        cx.notify();
    }

    /// One of several, as a card of its own shows it; none: all of them again.
    pub fn open_row(&mut self, row: Option<&str>, cx: &mut Context<Self>) {
        let Some(proposing) = &mut self.proposing else { return };
        proposing.row = row.map(str::to_owned);
        proposing.open = row.is_some();
        proposing.focus = Some(None);
        self.scroll = gpui::ScrollHandle::new();
        cx.notify();
    }

    /// Goes back to all of them from one, where one is open.
    pub(super) fn row_closed(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.proposing.as_ref().is_some_and(|proposing| proposing.row.is_some());
        if open { self.open_row(None, cx); }
        open
    }

    /// Leaves one out of the yes, or takes it in again.
    pub fn pick_row(&mut self, row: &str, picked: bool, cx: &mut Context<Self>) {
        if self.answering.is_some() { return; }
        let Some(proposing) = &mut self.proposing else { return };
        if picked { proposing.out.remove(row); } else { proposing.out.insert(row.to_owned()); }
        cx.notify();
    }

    /// The face of the one that's open.
    pub(super) fn row_look(&self) -> Option<(&str, &kuvo_box::areas::Look)> {
        let id = self.proposing.as_ref()?.row.as_deref()?;
        let row = self.proposal()?.rows.iter().find(|row| row.id == id)?;
        Some((&row.id, row.look.as_ref()?))
    }

    /// The person is at the card: what was different, they've seen.
    pub(super) fn proposal_seen(&mut self, cx: &mut Context<Self>) {
        if let Some(proposing) = self.proposing.as_mut().filter(|proposing| !proposing.seen) {
            proposing.seen = true;
            cx.notify();
        }
    }

    pub fn accept_proposal(&mut self, cx: &mut Context<Self>) {
        if self.still() { return; }
        let (Some(proposal), Some(proposing)) = (self.proposal().cloned(), &mut self.proposing) else { return };
        if proposal.accept.is_none() || proposal.holds.is_some() {
            return;
        }
        let edited = proposing.edited(cx);
        if proposal.by_hand.is_some() && edited.is_empty() {
            return;
        }
        let picked = (!proposal.rows.is_empty()).then(|| proposing.picked(&proposal));
        if picked.as_ref().is_some_and(Vec::is_empty) { return; }
        proposing.yes = true;
        self.answer(Answer::accept(&proposal.version, edited, picked), cx);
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
        proposing.open = true;
        if let Some((row, _)) = key.split_once('/') { proposing.row = Some(row.to_owned()); }
        proposing.refused = Some(key.clone());
        proposing.focus = Some(Some(key));
    }

    pub(super) fn proposal_card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let all = self.proposal()?.clone();
        let mut says = self.says();
        // One of several, opened: it's drawn as a card of its own, with the answers to all of them.
        let one = self.proposing.as_ref()?.row.as_ref().and_then(|row| all.of_row(row));
        if one.is_some() { (says.line, says.why, says.note) = (None, None, None); }
        let opened = one.is_some();
        let proposal = one.unwrap_or_else(|| Proposal { changes: if all.rows.is_empty() { all.changes.clone() } else { Vec::new() }, ..all.clone() });
        // (Its own name, where no field of it is that.)
        let title = self.proposing.as_ref()?.row.as_ref().and_then(|open| all.rows.iter().find(|row| row.id == *open))
            .map_or_else(|| says.title.clone(), |row| row.title.clone().into());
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
        let room = draw::tallest(window);
        for text in &proposing.fields {
            text.field.update(cx, |field, _| field.set_editor_height((room - px(130.)).max(px(100.)), false));
        }

        let named = |part: &str| self.named(part);
        let washed = |change: &Proposed| change.changed && !proposing.seen;
        let field_of = |change: &Proposed, cx: &App| {
            let field = proposing.field(&change.key).filter(|_| whole && (proposing.open || change.first.is_none()))?.clone();
            let selector = named(&format!("proposal-{}", change.key));
            let field = div().w_full().debug_selector(move || selector).child(field);
            Some(if washed(change) { kuvo_ui::ask::changed(field.min_w(px(120.)), cx) } else { field.into_any_element() })
        };
        let head = proposal.changes.iter().find(|change| change.style == ProposedStyle::Title).and_then(|change| field_of(change, cx)).unwrap_or_else(|| div().child(title).into_any_element());
        let mut card = self.framed("proposal", head, &says, window, cx);
        let shown: Vec<&Proposed> = proposal.changes.iter().filter(|change| whole || !change.same).collect();
        let bands = shown.iter().filter(|change| change.style == ProposedStyle::Diff).count();
        // Facts stand together, under a line; what each sets that's longer comes after them.
        let (facts, shown): (Vec<_>, Vec<_>) = shown.into_iter().partition(|change| change.fact.is_some());
        let mut facts = Some(facts).filter(|facts| !facts.is_empty());
        let folds = proposal.changes.iter().any(|change| change.more);
        for (at, change) in shown.iter().copied().enumerate() {
            if change.more && !proposing.open { continue; }
            let labelled = proposal::says_which(&shown, at);
            // (The job is what the facts are about: they follow it.)
            if change.style == ProposedStyle::Text && let Some(facts) = facts.take() {
                card = card.text(self.facts(&facts, folds, proposing, cx));
            }
            if let Some(first) = change.first {
                let text = proposing.field(&change.key).map_or_else(|| change.now.clone().unwrap_or_default(), |field| field.read(cx).text().to_owned());
                let field = field_of(change, cx);
                let part = self.start_of(change, text, first, field, washed(change), cx);
                let part = div().when(proposal::replaced(change), |d| d.text_color(cx.theme().colors.text_muted)).child(part);
                card = if labelled || change.style == ProposedStyle::Text { card.labelled(change.title.clone(), part) } else { card.part(part) };
                continue;
            }
            if let Some(field) = field_of(change, cx) {
                card = match change.style {
                    ProposedStyle::Title => card,
                    ProposedStyle::Markdown if !labelled => card.text(field),
                    ProposedStyle::Diff if !labelled && change.now.as_deref().is_some_and(|now| now.contains('\n')) && !change.key.starts_with("file:") => card.text(field),
                    _ => card.labelled(change.title.clone(), field),
                };
                continue;
            }
            if let Some(face) = self.faces.as_ref().and_then(|faces| faces(change.bot.as_deref().unwrap_or(&change.key), px(20.), cx)) {
                let id = self.named(&format!("proposal-{}", change.key));
                let row = kuvo_ui::AskRow::new(id, face, change.title.clone(), change.now.clone().unwrap_or_default());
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
                labelled,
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

        if let Some(facts) = facts.take() {
            card = card.text(self.facts(&facts, folds, proposing, cx));
        }

        // (Where there are no facts to have it, the way to what's folded has a line of its own.)
        if folds && !opened && proposal.changes.iter().all(|change| change.fact.is_none()) {
            let behind: Vec<_> = proposal.changes.iter().filter(|change| change.more).collect();
            let label = match behind.as_slice() {
                _ if proposing.open => "Show Less".to_owned(),
                [one] => format!("Show {}", one.title),
                more => format!("Show {} More Files", more.len()),
            };
            let open = !proposing.open;
            let button = self.button("proposal-more", label).ghost().hanging().on_click(cx.listener(move |this, _, _, cx| this.open_proposal(open, None, cx)));
            let selector = self.named("proposal-more");
            card = card.part(div().flex().child(div().debug_selector(move || selector).child(button)));
        }

        for row in &proposal.rows {
            card = card.row(self.row_of(&all.kind, row, proposing, cx));
        }
        if opened {
            card = card.aside(self.button("proposal-back", "Back").ghost().icon(IconName::ChevronLeft).on_click(cx.listener(|this, _, _, cx| this.open_row(None, cx))));
        }

        // What went wrong comes first, then what has changed, then what a yes means.
        let trouble;
        (card, trouble) = self.with_trouble(card);
        if self.is_taken_back() { return Some(self.closes(card, cx).into_any_element()); }
        if !trouble && let Some(holds) = proposal.holds.clone() {
            card = card.working(holds);
        } else if !trouble {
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
        let none = !all.rows.is_empty() && proposing.picked(&all).is_empty();
        if let Some(accept) = accept_of(&all, proposing).filter(|_| proposal.by_hand.is_none() || edited || busy) {
            let label = if failed && proposing.yes && proposing.refused.is_none() { "Try Again".to_owned() } else { accept };
            let yes = button("proposal-accept", label);
            let yes = if proposal.destructive { yes.destructive() } else { yes.primary() };
            card = card.action(placed("proposal-accept", yes.loading(busy && proposing.yes).in_place().disabled(rests || none || proposal.holds.is_some() || busy && !proposing.yes).on_click(cx.listener(move |this, _, window, cx| {
                if this.presentation != presentation || this.still() { return; }
                // (Done elsewhere in the app: the card waits, and ends by itself once it is.)
                match this.proposal().and_then(|proposal| proposal.goes.clone()).filter(|goes| proposal::opens(goes).is_some()) {
                    Some(goes) => window.dispatch_action(Box::new(crate::area::OpenPlace { what: goes }), cx),
                    None => this.accept_proposal(cx),
                }
            }))));
        }
        Some(card.into_any_element())
    }

    /// One of several, on its line: whether it's in, its face, its name and what it does.
    fn row_of(&self, kind: &str, row: &ProposedRow, proposing: &Proposing, cx: &mut Context<Self>) -> kuvo_ui::AskRow {
        let id = self.named(&format!("proposal-row-{}", row.id));
        let face = row.look.as_ref().map_or_else(|| kuvo_ui::AskLead::from(proposal::icon(kind)).alone(cx), |look| crate::areas::bot_face(&row.id, look, kuvo_ui::ask::LEAD));
        // (What the person wrote on it is what they'd say yes to.)
        let written = |key: &str| proposing.field(&format!("{}/{key}", row.id)).map(|field| field.read(cx).text().to_owned());
        let edited = |key: &str| proposing.fields.iter().find(|text| text.key == format!("{}/{key}", row.id)).is_some_and(|text| text.field.read(cx).text() != text.told);
        let title = written("name").filter(|name| !name.trim().is_empty()).unwrap_or_else(|| row.title.clone());
        let words = written("job").filter(|_| edited("job")).and_then(|job| job.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned)).or_else(|| row.words.clone());
        let mut line = kuvo_ui::AskRow::new(id, face, title, words.unwrap_or_default());
        if let Some(small) = &row.small { line = line.small(small.clone()); }
        let which = row.id.clone();
        if row.made {
            line = line.came(kuvo_ui::Tone::Success);
        } else if row.picked.is_some() && row.failed.is_none() {
            let (view, which) = (cx.entity().downgrade(), which.clone());
            line = line.picked(!proposing.out.contains(&row.id), move |on, _, cx| { view.update(cx, |this, cx| this.pick_row(&which, on, cx)).ok(); });
        } else {
            line = line.came(kuvo_ui::Tone::Warning);
        }
        let view = cx.entity().downgrade();
        line.on_press(move |_, cx| { view.update(cx, |this, cx| this.open_row(Some(&which), cx)).ok(); })
    }

    /// What's set in a word or two each, together. Those behind Details show once it's pressed.
    fn facts(&self, facts: &[&Proposed], folds: bool, proposing: &Proposing, cx: &mut Context<Self>) -> AnyElement {
        let shown: Vec<_> = facts.iter().filter(|fact| proposing.open || !fact.more).collect();
        let last = shown.len().saturating_sub(1);
        div().flex().flex_col().children(shown.into_iter().enumerate().map(|(at, fact)| {
            let selector = self.named(&format!("proposal-{}", fact.key));
            let words = SharedString::from(fact.now.clone().unwrap_or_default());
            let mut line = kuvo_ui::AskFact::new(proposal::fact_icon(fact.fact.as_deref().unwrap_or_default()), words).changed(fact.changed && !proposing.seen);
            if folds && !proposing.open && at == last {
                line = line.end(self.button("proposal-details", "Details").ghost().on_click(cx.listener(|this, _, _, cx| this.open_proposal(true, None, cx))));
            }
            div().debug_selector(move || selector).child(line)
        })).into_any_element()
    }

    /// The first lines of a longer text, and all of it once it's opened: to write in, where it can
    /// be changed.
    fn start_of(&self, change: &Proposed, text: String, first: usize, field: Option<AnyElement>, washed: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = self.named(&format!("proposal-{}", change.key));
        let open = self.proposing.as_ref().is_some_and(|proposing| proposing.open);
        if !open {
            let start = kuvo_ui::AskText::new(id, text, first, cx.listener(|this, _, _, cx| this.open_proposal(true, None, cx))).changed(washed);
            let key = change.key.clone();
            return if change.editable { start.on_press(cx.listener(move |this, _, _, cx| this.open_proposal(true, Some(&key), cx))) } else { start }.into_any_element();
        }
        let less = self.button(&format!("proposal-{}-less", change.key), "Show Less").ghost().hanging().on_click(cx.listener(|this, _, _, cx| this.open_proposal(false, None, cx)));
        let whole = field.unwrap_or_else(|| div().w_full().debug_selector(move || id).child(text).into_any_element());
        div().child(whole).when(change.editable, |d| d.child(div().pt(space::S1).flex().child(less))).into_any_element()
    }
}
