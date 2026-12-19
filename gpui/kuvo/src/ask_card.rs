//! What a conversation waits on you for, as a card in the composer's place (as the Mac and the
//! phone show it): a permission with what it would run or change and its numbered answers, the
//! agent's questions one at a time with their choices and a line for your own words, or what the
//! box asks you itself (something from the vault), drawn as a permission is, with the box's words and numbered answers. Each is drawn
//! as the box words it (`sessions.asks`), and answered through the box. Where more than one waits,
//! "2 of 3" pages through them; the one shown stays while others come and go (KuvoClient's
//! `AskPlace`).

mod integration;
mod key;
mod stack;

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::asks::{Answer, Ask, Asks, Choice, Permission, Question, Vault};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextField, TextFieldEvent, TextRow, TypeSize,
    menu::Tooltip,
    output::{DiffView, OutputWell, parse_patch},
    theme::{radius, space},
};
use sha2::{Digest as _, Sha256};

/// How long the card shown stays still before its keys answer.
pub const QUIET: std::time::Duration = std::time::Duration::from_millis(600);

/// Which ask shows, one at a time, and where it is among them: it stays while it waits, whatever
/// comes meanwhile; once it's answered, the next after it shows (or, after the last, the one
/// before). As KuvoClient's `AskPlace`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AskPlace {
    shown: Option<String>,
    waiting: Vec<String>,
}

impl AskPlace {
    /// The asks waiting now, in their order.
    pub fn update(&mut self, now: Vec<String>) {
        let was = std::mem::replace(&mut self.waiting, now);
        let now = &self.waiting;
        if now.is_empty() {
            self.shown = None;
            return;
        }
        if self.shown.as_ref().is_some_and(|shown| now.contains(shown)) {
            return;
        }
        let at = self.shown.as_ref().and_then(|shown| was.iter().position(|id| id == shown));
        self.shown = match at {
            Some(at) => was[at + 1..].iter().find(|id| now.contains(id)).or_else(|| was[..at].iter().rev().find(|id| now.contains(id))).cloned().or_else(|| now.first().cloned()),
            None => now.first().cloned(),
        };
    }

    pub fn show(&mut self, index: usize) {
        if let Some(id) = self.waiting.get(index) {
            self.shown = Some(id.clone());
        }
    }

    pub fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }

    pub fn index(&self) -> Option<usize> {
        self.shown.as_ref().and_then(|shown| self.waiting.iter().position(|id| id == shown))
    }

    pub fn count(&self) -> usize {
        self.waiting.len()
    }

    /// "2 of 3", where more than one waits.
    pub fn words(&self) -> Option<String> {
        let index = self.index()?;
        (self.waiting.len() > 1).then(|| format!("{} of {}", index + 1, self.waiting.len()))
    }
}

/// One numbered answer on a card: its number, its words, what Always names (as code) and the words
/// after it, for a question that takes several whether it's picked, and its hover text.
struct AnswerRow {
    id: SharedString,
    number: usize,
    title: String,
    named: Option<String>,
    after: Option<String>,
    checked: Option<bool>,
    help: Option<String>,
}

impl AnswerRow {
    /// One of an ask's choices, as the box words it.
    fn of(choice: &Choice, at: usize) -> AnswerRow {
        let id = match &choice.item {
            Some(item) => format!("ask-choice-{}-{item}", choice.answer),
            None => format!("ask-choice-{}", choice.answer),
        };
        AnswerRow { id: id.into(), number: at + 1, title: choice.title.clone(), named: choice.named.clone(), after: choice.after.clone(), checked: None, help: choice.help.clone() }
    }
}

/// The answers this app offers for what the box asks itself: all of its choices. One that makes a
/// grant (`confirm`, Always Allow) first makes sure it's you, as showing a saved value does.
pub fn offered(choices: &[Choice]) -> Vec<Choice> {
    choices.to_vec()
}

/// What macOS's "Kuvo is trying to …" says for a grant: the choice's own words, lowercased
/// ("always allow Scout to use “Deploy notes”").
fn grant_reason(choice: &Choice) -> String {
    let words = choice.spoken.clone().or_else(|| choice.help.clone()).unwrap_or_else(|| "allow it from now on".into());
    let mut chars = words.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or(words)
}

/// Keep editable text separate from option values until the whole card is answered.
#[derive(Default)]
struct QuestionDraft {
    picked: Vec<String>,
    written: String,
}

impl QuestionDraft {
    fn answered(&self) -> bool {
        !self.picked.is_empty() || !self.written.trim().is_empty()
    }

    fn values(&self) -> Vec<String> {
        let mut values = self.picked.clone();
        let text = self.written.trim();
        if !text.is_empty() && !values.iter().any(|value| value == text) {
            values.push(text.to_owned());
        }
        values
    }
}

/// Keep the prompt and options out of the file. A replacement can reuse the same ID
/// and field keys. Position labels, on the other hand, can change while typing.
fn question_prefix(scope: &str, question: &Question) -> String {
    let fields: Vec<_> = question.questions.iter().map(|asked| {
        let options: Vec<_> = asked.options.iter().map(|o| (&o.value, &o.label, &o.description)).collect();
        (&asked.key, &asked.title, &asked.question, options, asked.multiple, asked.custom, asked.required)
    }).collect();
    let identity = (&question.session, &question.id, &question.group, &question.title, fields);
    let bytes = serde_json::to_vec(&identity).expect("question strings and flags");
    format!("{scope}{:x}:", Sha256::digest(bytes))
}

pub struct AskCard {
    client: BoxClient,
    session: String,
    asks: Vec<Ask>,
    /// Whether `asks` is the box's last list whole (none left out, none answered from here since):
    /// only then is where each is among them as its box says it (`of`).
    as_told: bool,
    place: AskPlace,
    expanded: Option<bool>,
    /// A question's: which of its questions shows, and what's picked for each (by its key).
    question: usize,
    drafts: HashMap<String, QuestionDraft>,
    /// Local draft keys for this computer and conversation, then each pending question.
    scope: Option<String>,
    prefixes: HashMap<String, String>,
    /// The line for your own words: a permission's "Tell It What to Do Instead…", or a question's
    /// own answer. Open while it shows.
    words: Entity<TextField>,
    key: Option<key::KeyFields>,
    controls: Vec<integration::Control>,
    // A press belongs to one presentation, even when a replacement
    // request has the same controls or reuses the ID with a new URL.
    presentation: usize,
    instead: bool,
    /// A vault card's command shown whole, by its ask (folded to its first lines otherwise).
    whole_command: Option<String>,
    /// How wide a vault card's command well was last drawn: its lines wrap to it.
    command_width: Rc<std::cell::Cell<gpui::Pixels>>,
    /// An answer on its way, by its ask.
    answering: Option<String>,
    /// Why the last answer didn't go, and which ask it was for (said only on that one).
    failed: Option<String>,
    failed_for: Option<String>,
    /// Since when the card shown has been still: its keys answer only once it's been a moment
    /// ([`QUIET`]), so a key meant for the one before it (or for the composer it took the place of)
    /// never answers it, as the Mac's `KeysTyped` holds them.
    quiet_since: Option<std::time::Instant>,
    /// What's shown moved on since it was last drawn (see [`AskCard::moved_on`]).
    refocus: bool,
    focus: FocusHandle,
    /// A card beside a message box it doesn't take the place of (a group chat's): its keys answer
    /// only while it has the keyboard (clicked). Its parts are
    /// named under this, so one card is told from another.
    beside: Option<String>,
    /// Whether the card has number keys, as last drawn ([`AskCard::numbered_keys`]).
    numbers: bool,
    tasks: Vec<Task<()>>,
    _words: Subscription,
}

impl Focusable for AskCard {
    /// The card itself as it comes (its line takes the keyboard only once it's clicked, or Instead
    /// opens it), so what you were typing elsewhere never lands in it.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.instead { self.words.focus_handle(cx) } else { self.focus.clone() }
    }
}

impl AskCard {
    pub fn new(client: BoxClient, session: String, computer: Option<&str>, cx: &mut Context<Self>) -> AskCard {
        let words = cx.new(|cx| TextField::new(cx).within("your answer").in_frame().submits_on_enter(true));
        let subscription = cx.subscribe(&words, |this: &mut AskCard, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.submit_words(cx),
            TextFieldEvent::Cancel => {
                if this.instead {
                    this.instead = false;
                    cx.notify();
                }
            }
            // (Typing in its own line, which takes the keyboard only once it's clicked or Instead
            // opens it, isn't counted: as the Mac's `KeysTyped` leaves out the card's own line.)
            TextFieldEvent::Changed => {
                if let Some(asked) = this.shown_question() {
                    let multiple = asked.multiple;
                    let key = asked.key.clone();
                    let draft = this.drafts.entry(key).or_default();
                    let text = this.words.read(cx).text();
                    // set_text also emits Changed on restore and navigation.
                    if draft.written == text {
                        return;
                    }
                    draft.written = text.to_owned();
                    if !multiple && !draft.written.trim().is_empty() {
                        draft.picked.clear();
                    }
                    this.keep_words(cx);
                }
                cx.notify();
            }
        });
        // A remote connection without a computer key must never borrow local drafts.
        let scope = (computer.is_some_and(|key| !key.is_empty()) || (computer.is_none() && client.here())).then(|| {
            let owner = serde_json::to_vec(&(computer, &session)).expect("computer and session strings");
            format!("question:{:x}:", Sha256::digest(owner))
        });
        AskCard {
            scope,
            prefixes: HashMap::new(),
            client,
            session,
            asks: Vec::new(),
            as_told: true,
            place: AskPlace::default(),
            expanded: None,
            question: 0,
            drafts: HashMap::new(),
            words,
            key: None,
            controls: Vec::new(),
            presentation: 0,
            instead: false,
            whole_command: None,
            command_width: Rc::default(),
            answering: None,
            failed: None,
            failed_for: None,
            quiet_since: None,
            refocus: false,
            focus: cx.focus_handle(),
            beside: None,
            numbers: true,
            tasks: Vec::new(),
            _words: subscription,
        }
    }

    /// A card beside a message box, named `name` (see `beside`).
    pub fn beside(mut self, name: impl Into<String>) -> Self {
        self.beside = Some(name.into());
        self
    }

    /// One of its parts' names, under the card's own where it's beside a message box.
    fn named(&self, part: &str) -> String {
        match &self.beside {
            Some(card) => format!("{card}-{part}"),
            None => part.to_owned(),
        }
    }

    /// Whether its number keys answer now: always where it takes the message
    /// box's place; beside one, only while the card has the keyboard.
    fn numbered_keys(&self, window: &Window) -> bool {
        (self.beside.is_none() && !self.leaves_composer()) || self.focus.is_focused(window)
    }

    /// What the box says waits now.
    pub fn take(&mut self, asks: Asks, cx: &mut Context<Self>) {
        self.take_for(asks, None, cx);
    }

    pub(crate) fn take_for(&mut self, mut asks: Asks, group: Option<&str>, cx: &mut Context<Self>) {
        let before = self.place.shown().map(str::to_owned);
        let old_request = self.integration_request().cloned();
        let old_offer = self.key_offer();
        let previous = self.shown_prefix().map(str::to_owned);
        // A group shows only its own turns. Reconcile drafts against the full list first.
        self.prefixes = asks.asks.iter().filter_map(|ask| match ask {
            Ask::Question(q) => Some((q.id.clone(), question_prefix(self.scope.as_deref().unwrap_or_default(), q))),
            _ => None,
        }).collect();
        // (Nor against one its box says isn't all there is: what's missing may still wait.)
        if let Some(scope) = &self.scope && asks.unreadable.is_none() && !asks.asks.contains(&Ask::Unknown) {
            crate::unsent::forget_words(scope, |key| self.prefixes.values().any(|prefix| key.starts_with(prefix)), cx);
        }
        if let Some(group) = group {
            asks.asks.retain(|ask| ask.group() == Some(group));
        }
        // A number can now point to another item on the same request. Give
        // the new choices the same pause as a new card, preserving any entry.
        if let Some(Ask::Vault(old)) = self.shown()
            && asks.asks.iter().any(|ask| matches!(ask, Ask::Vault(new) if new.id == old.id && new.choices != old.choices))
        {
            self.quiet_since = Some(cx.background_executor().now());
        }
        let told = asks.asks.len();
        self.asks = asks.asks.into_iter().filter(|ask| *ask != Ask::Unknown).collect();
        self.as_told = self.asks.len() == told;
        self.place.update(self.asks.iter().map(|ask| ask.id().to_owned()).collect());
        if !self.can_fold() || self.place.shown() != before.as_deref() { self.expanded = None; }
        if self.place.shown() != before.as_deref() || self.shown_prefix() != previous.as_deref() || self.key_offer() != old_offer || self.integration_request() != old_request.as_ref() {
            self.reset(cx);
        }
        cx.notify();
    }

    /// Whether its keys answer now: it's been still a moment since the card shown changed.
    pub fn takes_keys(&self, cx: &App) -> bool {
        self.quiet_since.is_none_or(|since| cx.background_executor().now().saturating_duration_since(since) >= QUIET)
    }

    /// Whether anything waits (the card shows in the composer's place).
    pub fn is_asking(&self) -> bool {
        self.place.shown().is_some()
    }

    /// A posted question can sit beside a later command, even one
    /// waiting for its own permission. Only the latter needs a warning.
    pub(crate) fn waits_for_answer(&self) -> bool {
        self.asks.iter().any(|ask| !matches!(ask, Ask::Question(q) if q.posted))
    }

    pub fn place(&self) -> &AskPlace {
        &self.place
    }

    pub fn shown(&self) -> Option<&Ask> {
        let shown = self.place.shown()?;
        self.asks.iter().find(|ask| ask.id() == shown)
    }

    fn shown_question(&self) -> Option<&kuvo_box::asks::Asked> {
        match self.shown()? {
            Ask::Question(question) | Ask::Browser(question) => question.questions.get(self.question),
            _ => None,
        }
    }

    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    fn shown_prefix(&self) -> Option<&str> {
        let Ask::Question(question) = self.shown()? else { return None };
        self.prefixes.get(&question.id).map(String::as_str)
    }

    fn saved_prefix(&self) -> Option<&str> {
        self.scope.as_ref()?;
        self.shown_prefix()
    }

    fn keep_words(&self, cx: &mut App) {
        let Some(asked) = self.shown_question().filter(|asked| asked.custom) else { return };
        let Some(prefix) = self.saved_prefix() else { return };
        let words = self.drafts.get(&asked.key).map_or("", |draft| draft.written.as_str());
        crate::unsent::keep_words(format!("{prefix}{}", self.question), words, cx);
    }

    fn key_offer(&self) -> Option<kuvo_box::asks::AddItem> {
        let Ask::Vault(vault) = self.shown()? else { return None };
        vault.choices.last().filter(|choice| choice.answer == "reject")?;
        vault.entry()
    }

    /// Restore only editable text on the same pending question. No choices or actions.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.moved_on();
        self.presentation = self.presentation.wrapping_add(1);
        self.controls = self.integration_controls(cx);
        self.key = self.key_offer().filter(|_| self.client.local_vault().is_some()).map(|offer| key::KeyFields::new(&offer, cx));
        self.quiet_since = Some(cx.background_executor().now());
        self.question = 0;
        self.drafts.clear();
        if let (Some(Ask::Question(question)), Some(prefix)) = (self.shown(), self.saved_prefix()) {
            self.drafts = question.questions.iter().enumerate().filter(|(_, asked)| asked.custom).filter_map(|(index, asked)| {
                let written = crate::unsent::words(&format!("{prefix}{index}"), cx)?;
                Some((asked.key.clone(), QuestionDraft { written, ..Default::default() }))
            }).collect();
        }
        self.instead = false;
        self.failed = None;
        let written = self.shown_question().and_then(|asked| self.drafts.get(&asked.key)).map(|draft| draft.written.clone()).unwrap_or_default();
        let masked = self.shown_question().and_then(|asked| asked.masked).unwrap_or(false);
        self.words.update(cx, |field, cx| {
            field.set_masked(masked, cx);
            field.set_text(written, cx);
        });
    }

    /// What's shown moved on (another ask, the next question): the line it had isn't drawn the same,
    /// so the keyboard goes back to the card as it's drawn next, and its keys wait again.
    fn moved_on(&mut self) {
        self.refocus = true;
    }

    /// Pages to the ask at `index`.
    pub fn show(&mut self, index: usize, cx: &mut Context<Self>) {
        self.place.show(index);
        self.reset(cx);
        cx.notify();
    }

    /// Sends `answer` for the ask shown; once the box has it, it's gone from here (the box's next
    /// word says what waits).
    fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some(ask) = self.place.shown().map(str::to_owned) else { return };
        if self.answering.is_some() {
            return;
        }
        if let Some(fields) = &self.key {
            fields.clear(cx);
        }
        self.answering = Some(ask.clone());
        self.failed = None;
        cx.notify();
        let prefix = self.prefixes.get(&ask).cloned();
        let (client, session, id) = (self.client.clone(), self.session.clone(), ask.clone());
        let task = cx.background_executor().spawn(async move { client.answer_ask(&session, &id, &answer) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // A late reply must not remove a replacement question's new draft.
                if this.prefixes.get(&ask) != prefix.as_ref() {
                    this.answering = None;
                    cx.notify();
                    return;
                }
                this.answered(&ask, result, cx);
            }).ok();
        }));
    }

    fn answered(&mut self, ask: &str, result: kuvo_box::Result<()>, cx: &mut Context<Self>) {
        self.answering = None;
        match result {
            // (Answered meanwhile elsewhere: gone all the same.)
            Ok(()) => self.drop_ask(ask, cx),
            Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 404 => self.drop_ask(ask, cx),
            Err(error) => {
                // (As its box said it beforehand: it may not be there to ask now.)
                // COMPAT(2027-03-11): a box before `answerFailed` doesn't; goes with the app's other old-box fallbacks.
                let said = self.client.answer_failed().unwrap_or_else(|| "The answer didn’t go".into());
                self.failed = Some(format!("{said}: {error}"));
                self.failed_for = Some(ask.to_owned());
            }
        }
        cx.notify();
    }

    fn drop_ask(&mut self, ask: &str, cx: &mut Context<Self>) {
        if let Some(prefix) = self.prefixes.remove(ask) && self.scope.is_some() {
            crate::unsent::forget_words(&prefix, |_| false, cx);
        }
        let before = self.asks.len();
        self.asks.retain(|each| each.id() != ask);
        self.as_told &= self.asks.len() == before;
        let before = self.place.shown().map(str::to_owned);
        self.place.update(self.asks.iter().map(|ask| ask.id().to_owned()).collect());
        if !self.can_fold() || self.place.shown() != before.as_deref() { self.expanded = None; }
        if self.place.shown() != before.as_deref() {
            self.reset(cx);
        }
    }

    /// The numbered answers of the ask shown, as this app offers them: a permission's, or those of
    /// what the box asks itself.
    fn choices(&self) -> Vec<Choice> {
        match self.shown() {
            Some(Ask::Permission(permission)) => permission.choices.clone(),
            Some(Ask::Vault(vault)) => offered(&vault.choices),
            _ => Vec::new(),
        }
    }

    /// An answer picked (a permission's, or one of what the box asks itself): Instead opens the
    /// line for your words first.
    pub fn choose(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.choices();
        let Some(choice) = choices.get(at) else { return };
        if choice.answer == "instead" {
            self.instead = true;
            self.words.update(cx, |field, cx| field.set_text("", cx));
            window.focus(&self.words.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        let answer = Answer::choice(choice);
        if choice.confirm {
            return self.answer_once_its_you(answer, grant_reason(choice), cx);
        }
        self.answer(answer, cx);
    }

    /// An answer that lets something use what's yours from now on (Always Allow): sent once the
    /// system's check (Touch ID, Windows Hello) says it's you, as a saved value is shown. Cancelled,
    /// nothing goes and nothing is said; where the computer has no such check, it goes as it is.
    fn answer_once_its_you(&mut self, answer: Answer, reason: String, cx: &mut Context<Self>) {
        let Some(seeing) = crate::confirm_you::SeeValues::of(cx) else {
            return self.answer(answer, cx);
        };
        let Some(ask) = self.place.shown().map(str::to_owned) else { return };
        let checked = cx.background_executor().spawn(async move { seeing.check(&reason) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let said = checked.await;
            this.update(cx, |this, cx| {
                // (Moved on meanwhile: that ask isn't the one answered.)
                if this.place.shown() != Some(ask.as_str()) {
                    return;
                }
                use crate::confirm_you::Answer as Said;
                match said {
                    Said::Yes | Said::NoCheck => this.answer(answer, cx),
                    Said::No => {}
                    Said::CantAsk => {
                        this.failed = Some("Kuvo couldn’t make sure it’s you, so nothing was allowed from now on.".into());
                        this.failed_for = Some(ask);
                        cx.notify();
                    }
                }
            }).ok();
        }));
    }

    /// Navigation only switches the field and keyboard focus. It never answers the ask.
    pub fn show_question(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Ask::Question(question) | Ask::Browser(question)) = self.shown() else { return };
        let Some(asked) = question.questions.get(index) else { return };
        if index == self.question || self.answering.is_some() {
            return;
        }
        let written = self.drafts.get(&asked.key).map(|draft| draft.written.clone()).unwrap_or_default();
        self.question = index;
        let masked = self.shown_question().and_then(|asked| asked.masked).unwrap_or(false);
        self.words.update(cx, |field, cx| {
            field.set_masked(masked, cx);
            field.set_text(written, cx);
        });
        self.moved_on();
        self.quiet_since = Some(cx.background_executor().now());
        cx.notify();
    }

    /// A single choice advances. On the last page of a set, leave the choice editable
    /// until Answer (the numbered keyboard shortcut still answers directly).
    pub fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        self.pick_option(at, false, cx);
    }

    fn pick_option(&mut self, at: usize, shortcut: bool, cx: &mut Context<Self>) {
        let Some(Ask::Question(question)) = self.shown() else { return };
        let Some(asked) = question.questions.get(self.question) else { return };
        let Some(option) = asked.options.get(at) else { return };
        if self.answering.is_some() {
            return;
        }
        let multiple = asked.multiple;
        let advance = shortcut || question.questions.len() == 1 || self.question + 1 < question.questions.len();
        let value = option.value.clone();
        let draft = self.drafts.entry(asked.key.clone()).or_default();
        if multiple {
            if let Some(was) = draft.picked.iter().position(|picked| picked == &value) {
                draft.picked.remove(was);
            } else {
                draft.picked.push(value);
            }
        } else {
            draft.picked = vec![value];
            draft.written.clear();
            self.keep_words(cx);
            self.words.update(cx, |field, cx| field.set_text("", cx));
            if advance {
                self.next_question(cx);
            }
        }
        cx.notify();
    }

    pub fn next_question(&mut self, cx: &mut Context<Self>) {
        if self.can_go() {
            self.advance(cx);
        }
    }

    /// Skipping clears just this answer. Skipping them all dismisses the ask.
    pub fn skip(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = self.shown_question() else { return };
        if asked.required || self.answering.is_some() {
            return;
        }
        let key = asked.key.clone();
        self.drafts.remove(&key);
        self.keep_words(cx);
        self.words.update(cx, |field, cx| field.set_text("", cx));
        self.advance(cx);
    }

    fn advance(&mut self, cx: &mut Context<Self>) {
        let Some(Ask::Question(question) | Ask::Browser(question)) = self.shown() else { return };
        if self.question + 1 < question.questions.len() {
            return self.show_question(self.question + 1, cx);
        }
        // A jump may have passed a required question, or an edit emptied it.
        if let Some(index) = self.missing_required(question) {
            return self.show_question(index, cx);
        }
        let answers: Vec<_> = question.questions.iter().filter_map(|asked| {
            let draft = self.drafts.get(&asked.key).filter(|draft| draft.answered())?;
            let values = if asked.masked.is_some() { vec![draft.written.clone()] } else { draft.values() };
            Some((asked.key.clone(), values, asked.multiple))
        }).collect();
        let answer = if answers.is_empty() { Answer::dismiss() } else { Answer::questions(answers) };
        self.answer(answer, cx);
    }

    fn missing_required(&self, question: &Question) -> Option<usize> {
        question.questions.iter().position(|asked| asked.required && !self.answered_question(&asked.key))
    }

    fn answered_question(&self, key: &str) -> bool {
        self.drafts.get(key).is_some_and(QuestionDraft::answered)
    }

    fn can_go(&self) -> bool {
        self.shown_question().is_some_and(|asked| self.answered_question(&asked.key))
    }

    /// The card's own focus, its line's included: where the keyboard is while it's on the card.
    pub fn focus_handle_any(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }

    /// Whether the card leaves the composer usable below it: an ask this app can't answer (the
    /// box's own, a form it can't take) doesn't hold the conversation up.
    pub fn leaves_composer(&self) -> bool {
        match self.shown() {
            Some(Ask::Question(_) | Ask::Other { .. }) => true,
            Some(Ask::Vault(vault)) => offered(&vault.choices).is_empty(),
            _ => false,
        }
    }

    /// Puts the ask away unanswered (×).
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.answer(Answer::dismiss(), cx);
    }

    fn submit_words(&mut self, cx: &mut Context<Self>) {
        // Return in its line answers as the button would, and no sooner than its keys.
        if !self.takes_keys(cx) {
            return;
        }
        if self.instead {
            let words = self.words.read(cx).text().trim().to_owned();
            if !words.is_empty() {
                self.answer(Answer::permission("instead", Some(words)), cx);
            }
        } else if self.shown_question().is_some() && self.can_go() {
            self.next_question(cx);
        }
    }

    /// Number keys pick, Return takes the first answer (Allow Once), Escape opens Instead's line.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.collapsed() { return; }
        let key = event.keystroke.key.as_str();
        let modified = event.keystroke.modifiers.modified();
        // What's typed in the card's line is words, never an answer.
        if modified || self.integration_request().is_some() || self.words.focus_handle(cx).is_focused(window) || self.key.as_ref().is_some_and(|fields| fields.focused(window, cx)) {
            return;
        }
        let answers = key == "enter" || key == "escape" || (key.len() == 1 && key.as_bytes()[0].is_ascii_digit());
        // Any other key is typing, as the Mac's `KeysTyped` counts it: the answers wait again.
        if !answers {
            self.quiet_since = Some(cx.background_executor().now());
            return;
        }
        // A key held down, or pressed before the card has been still a moment, answers nothing.
        if answers && (event.is_held || !self.takes_keys(cx)) {
            cx.stop_propagation();
            return;
        }
        let numbered = matches!(self.shown(), Some(Ask::Permission(_) | Ask::Vault(_)));
        match (self.shown().cloned(), key) {
            // Return and Escape: the answers its box marks them with (#5617), where it marks any.
            (Some(ask @ (Ask::Permission(_) | Ask::Vault(_))), "enter" | "escape") => {
                let choices = self.choices();
                // (Return that gives no answer here goes on, as it did; Escape is the card's still.)
                match ask.keys().and_then(|keys| keys.of(key)).and_then(|answer| choices.iter().position(|choice| choice.answer == answer)) {
                    Some(at) => self.choose(at, window, cx),
                    None if key == "enter" => return,
                    None => {}
                }
            }
            (Some(_), digit) if numbered && digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() && digit != "0" => {
                self.choose(digit.parse::<usize>().unwrap_or(1) - 1, window, cx);
            }
            (Some(Ask::Question(_)), digit) if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() && digit != "0" => {
                self.pick_option(digit.parse::<usize>().unwrap_or(1) - 1, true, cx);
            }
            // (Only as the button would: something picked or written.)
            (Some(Ask::Question(_) | Ask::Browser(_)), "enter") if self.can_go() => self.next_question(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // MARK: Drawing

    fn header(&self, icon: IconName, title: SharedString, dismiss: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let presentation = self.presentation;
        let count = self.place.count();
        let index = self.place.index().unwrap_or(0);
        // A locally shortened list (answered or unsupported asks) has its own positions
        // until the next list arrives.
        let pager = if self.as_told && self.shown().and_then(Ask::of).is_some() {
            self.shown().and_then(Ask::of).map(str::to_owned)
        } else {
            self.place.words()
        }.map(|words| {
            div()
                .flex()
                .items_center()
                .gap(space::S0_5)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(Button::icon_only("ask-before", IconName::ChevronLeft, "Ask Before").size(ButtonSize::Small).disabled(index == 0).on_click(cx.listener(move |this, _, _, cx| this.show(index.saturating_sub(1), cx))))
                .child(div().debug_selector({ let pager = self.named("ask-pager"); move || pager }).child(words))
                .child(div().debug_selector(|| "ask-after".into()).child(Button::icon_only("ask-after", IconName::ChevronRight, "Ask After").size(ButtonSize::Small).disabled(index + 1 >= count).on_click(cx.listener(move |this, _, _, cx| this.show(index + 1, cx)))))
        });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .gap(space::S2)
            .child(div().flex_none().pt(px(2.)).child(Icon::new(icon).size(IconSize::Nav).color(c.warning)))
            .child(div().flex_1().min_w_0().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
            .when(self.can_fold(), |d| d.child(self.collapse(cx)))
            .children(pager.map(|p| div().flex_none().child(p)))
            .when(dismiss, |d| d.child(div().flex_none().debug_selector({ let dismiss = self.named("ask-dismiss"); move || dismiss }).child(Button::icon_only("ask-dismiss", IconName::Close, "Don’t Answer").size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| {
                if this.presentation != presentation {
                    return;
                }
                if this.integration_request().is_some() {
                    window.focus(&this.focus, cx);
                }
                this.dismiss(cx);
            })))))
            .into_any_element()
    }

    /// A numbered answer: its keycap, its words (and what Always names, as code), picked or not.
    fn answer_row(&self, row: AnswerRow, on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let AnswerRow { id, number, title, named, after, checked, help } = row;
        let c = cx.theme().colors.clone();
        let busy = self.answering.is_some();
        let (hover, pressed) = (c.hover, c.pressed);
        let selector = self.named(id.as_ref());
        let on_click = Rc::new(on_click);
        let mut text_row = TextRow::wrapping(id, title.clone())
            .debug_selector(selector.clone())
            .gap(space::S2)
            .text_size(TypeSize::Small)
            .text_color(if busy { c.text_faint } else { c.text });
        // Keep question shortcuts visible as focus moves between the card
        // and the composer. Only the focused card receives those keystrokes.
        if self.numbers || checked.is_some() {
            let key = format!("{selector}-key");
            text_row = text_row.leading(div().flex_none().debug_selector(move || key).child(kuvo_ui::KeyCap::new(number.to_string())));
        }
        if let Some(checked) = checked {
            let multiple = self.shown_question().is_some_and(|field| field.multiple);
            text_row = text_row.leading(
                div()
                    .flex_none()
                    .when(!multiple && !checked, |slot| slot.invisible())
                    .pt(px(2.))
                    .child(Icon::new(if checked { IconName::Check } else { IconName::Minus }).size(IconSize::Nav).color(if checked { c.accent } else { c.text_faint })),
            );
        }
        if named.is_some() || after.is_some() {
            text_row = text_row.body(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space::S1)
                    .child(div().min_w_0().child(title))
                    .children(named.map(|named| div().max_w_full().min_w_0().truncate().px(space::S1).rounded(radius::SMALL).bg(c.sunken).text_mono(TypeSize::Small).child(named)))
                    .children(after.map(|after| div().min_w_0().child(after))),
            );
        }
        text_row
            .into_div(cx)
            .min_h(px(32.))
            .px(space::S2)
            .py(space::S1_5)
            .rounded(radius::NAV)
            .when(!busy, |d| {
                d.cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)).on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
            })
            .when_some(help, |d, help| {
                let help = SharedString::from(help);
                d.tooltip(move |_, cx| Tooltip::new(help.clone()).build(cx))
            })
            .into_any_element()
    }

    fn permission(&self, permission: &Permission, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let icon = if permission.command.is_some() {
            IconName::Terminal
        } else if !permission.files.is_empty() {
            IconName::Pencil
        } else {
            IconName::Shield
        };
        let mut parts = vec![self.header(icon, permission.title.clone().into(), false, cx)];
        if let Some(message) = permission.message.as_ref().filter(|message| !message.trim().is_empty()) {
            parts.push(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(message.clone()).into_any_element());
        }
        // What it would run, change or reach.
        if let Some(command) = &permission.command {
            parts.push(OutputWell::new(SharedString::from(format!("ask-command-{}", permission.id)), command.clone()).into_any_element());
        } else if !permission.files.is_empty() {
            for (n, file) in permission.files.iter().enumerate() {
                let view = DiffView::new(SharedString::from(format!("ask-diff-{}-{n}", permission.id)), Rc::new(parse_patch(&file.patch))).title(file.file.clone()).counts(file.additions as usize, file.deletions as usize);
                parts.push(view.into_any_element());
            }
        } else if !permission.resources.is_empty() {
            parts.push(OutputWell::new(SharedString::from(format!("ask-resources-{}", permission.id)), permission.resources.join("\n")).into_any_element());
        }
        let mut choices: Vec<AnyElement> = Vec::new();
        for (at, choice) in permission.choices.iter().enumerate() {
            if choice.answer == "instead" && self.instead {
                let placeholder = choice.placeholder.clone().unwrap_or_default();
                self.words.update(cx, |field, _| field.set_placeholder(placeholder));
                let mut input = kuvo_ui::TextInput::new(&self.words).selector(self.named("ask-instead"));
                if self.numbers {
                    input = input.leading(kuvo_ui::KeyCap::new((at + 1).to_string()));
                }
                choices.push(
                    input
                        .trailing(Button::new("ask-instead-send", "Send").size(ButtonSize::Small).accent().disabled(self.words.read(cx).text().trim().is_empty()).on_click(cx.listener(|this, _, _, cx| this.submit_words(cx))))
                        .into_any_element(),
                );
                continue;
            }
            choices.push(self.answer_row(AnswerRow::of(choice, at), move |this, window, cx| this.choose(at, window, cx), cx));
        }
        parts.push(div().flex().flex_col().gap(space::S0_5).children(choices).into_any_element());
        parts
    }

    /// The numbered answers of what the box asks itself, as this app offers them.
    fn choice_rows(&self, choices: &[Choice], cx: &mut Context<Self>) -> AnyElement {
        let presentation = self.presentation;
        let rows: Vec<AnyElement> = choices.iter().cloned().enumerate().map(|(at, choice)| {
            self.answer_row(AnswerRow::of(&choice, at), move |this, window, cx| {
                // A refresh can put a different item at this position.
                if this.presentation == presentation && this.choices().get(at) == Some(&choice) {
                    this.choose(at, window, cx);
                }
            }, cx)
        }).collect();
        div().flex().flex_col().gap(space::S0_5).children(rows).into_any_element()
    }

    /// What the agent asks of the vault: an item to use or one it needs, its words, and its
    /// answers (an item it needs, given by name).
    fn vault(&self, vault: &Vault, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let offer = self.key_offer();
        let entry = self.key.as_ref().zip(offer.as_ref());
        let title = entry.map_or(&vault.title, |(_, offer)| &offer.form.title);
        let mut parts = vec![self.header(IconName::Shield, title.clone().into(), false, cx)];
        if let Some(message) = vault.message.as_ref().filter(|message| !message.trim().is_empty()) {
            parts.push(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(message.clone()).into_any_element());
        }
        // The command it would run with them, its long lines wrapped (nothing to scroll to), folded
        // to its first lines as drawn with a button that shows it whole.
        if let Some(command) = &vault.command {
            let (id, whole) = (vault.id.clone(), self.whole_command.as_deref() == Some(vault.id.as_str()));
            let card = cx.entity().downgrade();
            parts.push(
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
        if let Some(site) = &vault.site {
            parts.push(div().flex().gap(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child("For").child(div().text_mono(TypeSize::Caption).child(site.clone())).into_any_element());
        }
        if let Some((fields, offer)) = entry && let Some((reject, existing)) = vault.choices.split_last() {
            parts.push(fields.draw(&offer.form, &reject.title, self.answering.is_some(), cx));
            if !existing.is_empty() {
                parts.push(self.choice_rows(existing, cx));
            }
            return parts;
        }
        if let Some(note) = &vault.note {
            parts.push(div().debug_selector({ let note = self.named("ask-note"); move || note }).text_ui(TypeSize::Small).text_color(c.text_muted).child(note.clone()).into_any_element());
        }
        parts.push(self.choice_rows(&vault.choices, cx));
        parts
    }

    fn question(&self, question: &Question, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let Some(asked) = question.questions.get(self.question).cloned() else { return Vec::new() };
        let title = asked.title.clone().unwrap_or_else(|| question.title.clone());
        let mut parts = vec![self.header(IconName::Question, title.into(), true, cx)];
        parts.push(div().text_ui(TypeSize::Body).text_color(c.text).child(asked.question.clone()).into_any_element());
        let picked = self.drafts.get(&asked.key).map(|draft| draft.picked.as_slice()).unwrap_or_default();
        let rows: Vec<AnyElement> = asked
            .options
            .iter()
            .enumerate()
            .map(|(at, option)| {
                let title = match &option.description {
                    Some(description) if !description.is_empty() => format!("{} · {description}", option.label),
                    _ => option.label.clone(),
                };
                let selected = picked.contains(&option.value);
                let checked = Some(selected);
                let row = AnswerRow { id: SharedString::from(format!("ask-option-{at}")), number: at + 1, title, named: None, after: None, checked, help: None };
                self.answer_row(row, move |this, _, cx| this.pick(at, cx), cx)
            })
            .collect();
        parts.push(div().flex().flex_col().gap(space::S0_5).children(rows).into_any_element());
        if asked.custom {
            let placeholder = if asked.options.is_empty() { "Write your answer" } else { "Or write your own response" };
            self.words.update(cx, |field, _| field.set_placeholder(placeholder));
            parts.push(kuvo_ui::TextInput::new(&self.words).selector(self.named("ask-words")).into_any_element());
        }
        let index = self.question;
        let count = question.questions.len();
        let last = index + 1 == count;
        let busy = self.answering.is_some();
        let mut footer = div().flex().items_center().gap(space::S2);
        if count > 1 {
            // The question icon and heading already give the position its context.
            let position = asked.of.as_deref().map(|of| of.strip_prefix("Question ").unwrap_or(of).to_owned());
            footer = footer.child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S0_5)
                    .child(Button::icon_only("ask-question-back", IconName::ChevronLeft, "Previous Question")
                        .size(ButtonSize::Small)
                        .disabled(busy || index == 0)
                        .on_click(cx.listener(move |this, _, _, cx| this.show_question(index.saturating_sub(1), cx))))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).children(position))
                    .child(Button::icon_only("ask-question-forward", IconName::ChevronRight, "Next Question")
                        .size(ButtonSize::Small)
                        .disabled(busy || last)
                        .on_click(cx.listener(move |this, _, _, cx| this.show_question(index + 1, cx)))),
            );
        }
        footer = footer.child(div().flex_1()).child(
            Button::new("ask-skip", "Skip")
                .size(ButtonSize::Small)
                .disabled(asked.required || busy)
                .on_click(cx.listener(|this, _, _, cx| this.skip(cx))),
        );
        if last {
            let (id, label) = if self.missing_required(question).is_some_and(|i| i < index) {
                ("ask-review", "Review")
            } else {
                ("ask-answer", "Answer")
            };
            footer = footer.child(
                Button::new(id, label)
                    .size(ButtonSize::Small)
                    .accent()
                    .disabled(!self.can_go() || busy)
                    .on_click(cx.listener(|this, _, _, cx| this.next_question(cx))),
            );
        }
        parts.push(footer.into_any_element());
        parts
    }
}

impl Render for AskCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Moved on while its line had the keyboard: the card takes it back, so its keys answer the
        // one now shown (and a key meant for the one before never lands in the new line).
        if std::mem::take(&mut self.refocus) && self.words.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        if self.collapsed() { return self.preview(cx); }
        self.numbers = self.numbered_keys(window);
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let parts: Vec<AnyElement> = match self.shown().cloned() {
            Some(Ask::Permission(permission)) => self.permission(&permission, cx),
            Some(Ask::Question(question) | Ask::Browser(question)) => self.question(&question, cx),
            Some(Ask::Vault(vault)) => self.vault(&vault, cx),
            Some(Ask::Elicitation(ask)) => self.integration(&ask, window, cx),
            Some(Ask::Other { title, message, dismiss, .. }) => vec![
                self.header(IconName::Question, title.into(), dismiss, cx),
                div().text_ui(TypeSize::Small).text_color(c.text_muted).child(message).into_any_element(),
                div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("This app can’t answer this kind yet.").into_any_element(),
            ],
            Some(Ask::Unknown) | None => Vec::new(),
        };
        let failed = self.failed.clone().filter(|_| self.failed_for.as_deref() == self.place.shown()).map(|why| kuvo_ui::Notice::said("ask-failed", kuvo_ui::Tone::Warning, why));
        // Beside a message box, the card that has the keyboard says so, as a focused field does.
        let ring = (self.beside.is_some() && self.numbers).then(|| kuvo_ui::button::focus_ring(c.focus_ring));
        let selector = self.named("ask-card");
        div()
            .id("ask-card")
            .debug_selector(move || selector)
            .key_context("AskCard")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.key_down(event, window, cx)))
            .map(|frame| {
                if self.integration_request().is_some() {
                    let body = div().id(("integration-card", self.presentation)).flex().flex_col().gap(space::S3).p(space::S4).children(parts).children(failed);
                    frame.child(kuvo_ui::Card::new().flush().child(body))
                } else {
                    frame.flex().flex_col().gap(space::S3).p(space::S4)
                        .rounded(radius::CARD).bg(c.surface).border_1().border_color(c.border_strong)
                        .shadow(ring.unwrap_or_else(|| theme.card_shadow()))
                        .children(parts).children(failed)
                }
            }).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn the_ask_shown_stays_while_others_come_and_the_next_shows_once_its_answered() {
        let mut place = AskPlace::default();
        place.update(ids(&["a", "b"]));
        assert_eq!((place.shown(), place.words().as_deref()), (Some("a"), Some("1 of 2")));
        place.show(1);
        place.update(ids(&["c", "a", "b"]));
        assert_eq!(place.shown(), Some("b"), "a new one doesn't take its place");
        place.update(ids(&["c", "a"]));
        assert_eq!(place.shown(), Some("a"), "the last answered: the one before it");
        place.update(ids(&["c", "a", "d"]));
        place.update(ids(&["c", "d"]));
        assert_eq!(place.shown(), Some("d"), "the next after it");
        place.update(Vec::new());
        assert_eq!((place.shown(), place.words()), (None, None));
    }

    #[gpui::test]
    fn question_words_return_after_a_failed_reply_and_an_incomplete_list(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| crate::unsent::init(folder.path().to_owned(), None, cx));
        for group in [None, Some("grp_blog")] {
            let client = BoxClient::new(crate::stand_in::StandIn::new(crate::stand_in::Replies::Never));
            let card = cx.new(|cx| AskCard::new(client, "ses_cms".into(), Some("one"), cx));
            let mut question = crate::stand_in::cms_question();
            question["group"] = serde_json::json!(group);
            let waiting = || serde_json::from_value(serde_json::json!({ "asks": [question] })).unwrap();
            card.update(cx, |card, cx| {
                card.take_for(waiting(), group, cx);
                card.words.update(cx, |field, cx| field.set_text("half an answer".to_owned(), cx));
            });
            card.update(cx, |card, cx| {
                let refused = kuvo_box::Refusal::from_answer(503, br#"{"message":"The engine isn't answering."}"#);
                card.answered("frm_cms", Err(kuvo_box::Error::Refused(refused)), cx);
                assert!(card.is_asking());
                let incomplete = Asks { asks: vec![], unreadable: Some("Couldn't read the vault's requests.".into()) };
                card.take_for(incomplete, group, cx);
                assert!(!card.is_asking());
            });
            card.update(cx, |card, cx| {
                card.take_for(waiting(), group, cx);
                assert_eq!(card.words.read(cx).text(), "half an answer");
                let gone = kuvo_box::Refusal::from_answer(404, br#"{"message":"It isn't waiting any more."}"#);
                card.answered("frm_cms", Err(kuvo_box::Error::Refused(gone)), cx);
                card.take_for(waiting(), group, cx);
                assert!(card.words.read(cx).text().is_empty());
            });
        }
    }

    /// A group chat's card reads the whole of what its bot asks before it keeps only the chat's:
    /// neither what's asked outside the chat nor a list that isn't whole loses an unfinished answer.
    #[gpui::test]
    fn a_group_chats_card_drops_a_draft_only_on_a_whole_list_without_its_question(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| crate::unsent::init(folder.path().to_owned(), None, cx));
        let client = BoxClient::new(crate::stand_in::StandIn::new(crate::stand_in::Replies::Never));
        let card = cx.new(|cx| AskCard::new(client, "ses_cms".into(), Some("one"), cx));
        let read = |asks: serde_json::Value| serde_json::from_value::<Asks>(asks).unwrap();
        let question = crate::stand_in::cms_question();
        card.update(cx, |card, cx| {
            // (Asked in the bot's own conversation, where its answer was begun.)
            card.take_for(read(serde_json::json!({ "asks": [question] })), Some("grp_blog"), cx);
            assert!(!card.is_asking(), "not this chat's");
            let key = format!("{}0", card.prefixes["frm_cms"]);
            crate::unsent::keep_words(key.clone(), "half an answer", cx);
            card.take_for(read(serde_json::json!({ "asks": [question] })), Some("grp_blog"), cx);
            card.take_for(read(serde_json::json!({ "asks": [], "unreadable": "Couldn't read the vault's requests." })), Some("grp_blog"), cx);
            assert_eq!(crate::unsent::words(&key, cx).as_deref(), Some("half an answer"));
            card.take_for(read(serde_json::json!({ "asks": [] })), Some("grp_blog"), cx);
            assert_eq!(crate::unsent::words(&key, cx), None, "a whole list without it: it's over");
        });
    }
}
