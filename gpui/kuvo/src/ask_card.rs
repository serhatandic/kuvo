//! What a conversation asks you, as one card over its message box, whatever kind it is: a
//! permission, an agent's questions, something for the Vault, a page's code, an integration's form,
//! or what an agent proposes. Each is drawn as the box words it (`sessions.asks`) with
//! [`kuvo_ui::AskFrame`] (`draw`), and answered through the box. Where more than one waits, "2 of 3"
//! pages through them; the one shown stays while others come and go ([`AskPlace`]). Folded, they're
//! one line on the message box (`fold`), which is always there: what's written in it is a message,
//! never an answer. The keyboard is the message box's until the person goes to the card.

mod draw;
mod fold;
mod folder;
mod integration;
mod key;
mod page;
mod project;
mod proposal;
mod rest;
mod several;
mod vault;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::asks::{Answer, Ask, Asks, Choice, Permission, Question, Shown, Vault};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, IconName, StyledType, TextField, TextFieldEvent, TextRow, TypeSize,
    output::{DiffView, OutputWell, parse_patch},
    theme::space,
};
pub use fold::{Beside, on_box, open_over, over};
pub use page::Pages;
pub use several::Several;
use sha2::{Digest as _, Sha256};

/// How long the card shown stays still before its keys answer.
pub const QUIET: std::time::Duration = std::time::Duration::from_millis(600);

/// How long the card that comes after one that was answered takes no press.
pub const SETTLES: std::time::Duration = std::time::Duration::from_millis(400);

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

/// The answers this app offers for what the box asks itself: all of its choices. One that makes a
/// grant (`confirm`, Always Allow) first makes sure it's you, as showing a saved value does.
pub fn offered(choices: &[Choice]) -> Vec<Choice> {
    choices.to_vec()
}

fn choice_id(choice: &Choice) -> String {
    match &choice.item {
        Some(item) => format!("ask-choice-{}-{item}", choice.answer),
        None => format!("ask-choice-{}", choice.answer),
    }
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

/// A question's line for the person's own words: behind "Something else…" where there are answers
/// to pick, until it's opened.
struct Line {
    field: Entity<TextField>,
    open: bool,
    _changes: Subscription,
}

/// The bot that asks.
pub struct Asker {
    /// Its name, where others can ask in the same chat too: said wherever its box doesn't.
    pub name: Option<SharedString>,
    /// Its face, at a size; an agent's own mark without one.
    pub face: Option<Rc<dyn Fn(gpui::Pixels) -> AnyElement>>,
}

/// What was typed in an ask that isn't the one shown now: back as it's shown again. In memory
/// only, as it may be a secret.
struct Held {
    key: Option<key::KeyFields>,
    controls: Vec<integration::Control>,
    folder: Option<Entity<TextField>>,
    saved: vault::Saved,
    instead: Option<String>,
}

/// Keep the prompt and options out of the file. A replacement can reuse the same ID
/// and field keys. Position labels, on the other hand, can change while typing.
type Opens = Rc<dyn Fn(&str, &mut Window, &mut App)>;
type Answers = Arc<dyn Fn(&str, &Answer) -> kuvo_box::Result<()> + Send + Sync>;
/// The face of whoever does a proposal's part: by their ID where it names a bot, else by the part's own key.
type Faces = Rc<dyn Fn(&str, gpui::Pixels, &App) -> Option<AnyElement>>;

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
    project: project::Start,
    asks: Vec<Ask>,
    /// Whether `asks` is the box's last list whole (none left out, none answered from here since):
    /// only then is where each is among them as its box says it (`of`).
    as_told: bool,
    place: AskPlace,
    /// Whether it's the one line on the message box.
    folded: bool,
    /// Whether the person writes in the message box: what comes then comes folded.
    writing: bool,
    /// A question's: which of its questions the number keys answer, what's picked and written for
    /// each (by its key), and their lines.
    at: usize,
    drafts: HashMap<String, QuestionDraft>,
    lines: HashMap<usize, Line>,
    held: Vec<(Ask, Held)>,
    /// A question you answered, asked again from the chat to change that. Only this app shows it.
    changing: Option<Question>,
    /// When the ask before the one shown was answered: a press meant for that one is never this
    /// one's ([`SETTLES`]).
    moved_on: Option<std::time::Instant>,
    /// Local draft keys for this computer and conversation, then each pending question.
    scope: Option<String>,
    prefixes: HashMap<String, String>,
    /// The line of a permission's "Something Else…", open while `instead`.
    words: Entity<TextField>,
    key: Option<key::KeyFields>,
    /// The folder a permission asks for, as it's edited.
    folder: Option<Entity<TextField>>,
    saved: vault::Saved,
    controls: Vec<integration::Control>,
    /// What an agent proposes, as the person reads and changes it.
    proposing: Option<proposal::Proposing>,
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
    /// The button that sent it.
    pressed: Option<String>,
    /// Why the last answer didn't go, and which ask it was for (said only on that one).
    failed: Option<rest::Failed>,
    failed_for: Option<String>,
    /// The button that answer was pressed on.
    failed_press: Option<String>,
    /// Since when the card shown has been still: its keys answer only once it's been a moment
    /// ([`QUIET`]), so a key meant for the one before it
    /// never answers it.
    quiet_since: Option<std::time::Instant>,
    /// What's shown moved on since it was last drawn: a field that had the keyboard may be gone, so
    /// the card takes it back.
    refocus: bool,
    focus: FocusHandle,
    /// Its middle's scroll: a question the keys come to is in sight.
    scroll: gpui::ScrollHandle,
    /// One of several cards (a group chat's): its parts are named under this.
    beside: Option<String>,
    asker: Option<Asker>,
    /// Any bot's face, for what each has a part in.
    faces: Option<Faces>,
    /// Where these are answered, unless that's the conversation's own asks.
    answers: Option<Answers>,
    /// Opens a session one of these is asked in, where that isn't this conversation.
    opens: Option<Opens>,
    /// How the page one of these is about opens beside the chat, where there's room for it.
    pages: Option<Pages>,
    /// The ask whose page the person went to from here.
    went: Option<String>,
    /// The computer that asks, by its name.
    computer: Option<String>,
    /// Why nothing can be answered now, while that computer is away.
    away: Option<String>,
    /// The ask shown though nobody waits for it any more: the person was at it as it went.
    taken_back: Option<String>,
    /// What was saved here for a request whose agent couldn't be told: only closed, never saved again.
    untold: Vec<Untold>,
    /// Whether the pointer is on the card, and the keyboard in it.
    pointed: bool,
    keys_in: bool,
    /// Which of a whole chat's asks this is, where it's drawn as one of those.
    among: Option<several::Among>,
    tasks: Vec<Task<()>>,
    _words: Subscription,
}

impl Focusable for AskCard {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

struct Untold {
    ask: String,
    words: String,
    closed: bool,
}

/// Whether what was typed for `held` belongs in `now`: the same ask, also where a name it would be
/// saved under was taken or came free meanwhile.
fn same_fields(held: &Ask, now: &Ask) -> bool {
    held == now || matches!((held, now), (Ask::Vault(held), Ask::Vault(now))
        if held.id == now.id && held.save_item.is_some() && held.save_item == now.save_item)
}

impl AskCard {
    pub fn new(client: BoxClient, session: String, computer: Option<&str>, cx: &mut Context<Self>) -> AskCard {
        let words = cx.new(|cx| TextField::new(cx).within("your answer").in_frame().submits_on_enter(true));
        let subscription = cx.subscribe(&words, |this: &mut AskCard, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.submit_words(cx),
            TextFieldEvent::Cancel => this.close_instead(cx),
            TextFieldEvent::Changed => cx.notify(),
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
            project: Default::default(),
            asks: Vec::new(),
            as_told: true,
            place: AskPlace::default(),
            folded: false,
            writing: false,
            at: 0,
            drafts: HashMap::new(),
            lines: HashMap::new(),
            held: Vec::new(),
            changing: None,
            moved_on: None,
            words,
            key: None,
            folder: None,
            saved: vault::Saved::default(),
            controls: Vec::new(),
            proposing: None,
            presentation: 0,
            instead: false,
            whole_command: None,
            command_width: Rc::default(),
            answering: None,
            pressed: None,
            failed: None,
            failed_for: None,
            failed_press: None,
            computer: None,
            away: None,
            taken_back: None,
            untold: Vec::new(),
            pointed: false,
            keys_in: false,
            among: None,
            quiet_since: None,
            refocus: false,
            focus: cx.focus_handle().tab_stop(true),
            scroll: gpui::ScrollHandle::new(),
            beside: None,
            asker: None,
            faces: None,
            answers: None,
            opens: None,
            pages: None,
            went: None,
            tasks: Vec::new(),
            _words: subscription,
        }
    }

    /// One of several cards, named `name`.
    pub fn beside(mut self, name: impl Into<String>) -> Self {
        self.beside = Some(name.into());
        self
    }

    /// How to open the session an ask came from.
    pub fn opens(&mut self, open: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.opens = Some(Rc::new(open));
    }

    /// Its answers go through `answers`, by the ask's ID.
    pub fn answered_by(mut self, answers: impl Fn(&str, &Answer) -> kuvo_box::Result<()> + Send + Sync + 'static) -> Self {
        self.answers = Some(Arc::new(answers));
        self
    }

    /// How its bots look now.
    pub fn set_faces(&mut self, faces: impl Fn(&str, gpui::Pixels, &App) -> Option<AnyElement> + 'static) {
        self.faces = Some(Rc::new(faces));
    }

    /// The card before this one was just answered: a press meant for that one isn't this one's.
    fn follows(&mut self, cx: &App) {
        self.moved_on = Some(cx.background_executor().now());
    }

    /// Whose asks these are, as they look now.
    pub fn set_asker(&mut self, asker: Option<Asker>) {
        self.asker = asker;
    }

    /// One of its parts' names, under the card's own where it's one of several.
    fn named(&self, part: &str) -> String {
        match &self.beside {
            Some(card) => format!("{card}-{part}"),
            None => part.to_owned(),
        }
    }

    /// What the box says waits now.
    pub fn take(&mut self, asks: Asks, cx: &mut Context<Self>) {
        self.take_for(asks, None, cx);
    }

    pub(crate) fn take_for(&mut self, mut asks: Asks, group: Option<&str>, cx: &mut Context<Self>) {
        let before = self.place.shown().map(str::to_owned);
        let known: std::collections::HashSet<String> = self.asks.iter().map(|ask| ask.id().to_owned()).collect();
        let old_request = self.integration_request().cloned();
        let old_offer = self.key_offer();
        let old_folder = self.folder_asked().cloned();
        let previous = self.shown_prefix().map(str::to_owned);
        let old_proposal = self.proposal().cloned();
        // A group shows only its own turns. Reconcile drafts against the full list first.
        self.prefixes = asks.asks.iter().filter_map(|ask| match ask {
            Ask::Question(q) => Some((q.id.clone(), question_prefix(self.scope.as_deref().unwrap_or_default(), q))),
            ask => Some((ask.id().to_owned(), proposal::prefix(self.scope.as_deref().unwrap_or_default(), ask)?)),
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
            && asks.asks.iter().any(|ask| matches!(ask, Ask::Vault(new) if new.id == old.id && (new.choices != old.choices || new.suggested_item != old.suggested_item)))
        {
            self.quiet_since = Some(cx.background_executor().now());
        }
        if let (Some(Ask::Vault(old)), Some(fields)) = (self.asks.iter().find(|ask| Some(ask.id()) == self.place.shown()), &mut self.key)
            && asks.asks.iter().any(|ask| matches!(ask, Ask::Vault(new) if new.id == old.id && new.save_conflict != old.save_conflict))
        {
            fields.forget_conflict();
        }
        let told = asks.asks.len();
        let whole = asks.unreadable.is_none();
        let mut now: Vec<Ask> = asks.asks.into_iter().filter(|ask| *ask != Ask::Unknown).collect();
        now.retain(|ask| !self.untold.iter().any(|untold| untold.closed && untold.ask == ask.id()));
        now.splice(0..0, self.changing.clone().map(Ask::Question));
        now.extend(self.asks.iter().filter(|ask| matches!(ask, Ask::Project { .. })).cloned());
        let was = std::mem::replace(&mut self.asks, now);
        self.as_told = self.asks.len() == told && self.changing.is_none();
        self.keep_taken_back(was, whole);
        self.place.update(self.asks.iter().map(|ask| ask.id().to_owned()).collect());
        self.arrived(&known, cx);
        self.held.retain(|(held, _)| self.asks.iter().any(|ask| same_fields(held, ask)));
        if self.place.shown() != before.as_deref() || self.shown_prefix() != previous.as_deref() || self.key_offer() != old_offer || self.folder_asked() != old_folder.as_ref() || self.integration_request() != old_request.as_ref() {
            self.reset(cx);
        } else {
            self.proposal_told(old_proposal.as_ref(), cx);
        }
        cx.notify();
    }

    /// Whether its keys answer now: it's been still a moment since the card shown changed.
    pub fn takes_keys(&self, cx: &App) -> bool {
        self.quiet_since.is_none_or(|since| cx.background_executor().now().saturating_duration_since(since) >= QUIET)
    }

    /// Whether anything waits here, shown or folded.
    pub fn is_asking(&self) -> bool {
        self.place.shown().is_some()
    }

    /// Whether something stands still until one of these is answered.
    pub(crate) fn waits_for_answer(&self) -> bool {
        self.asks.iter().any(|ask| self.taken_back.as_deref() != Some(ask.id()) && ask.shown().waits)
    }

    pub fn place(&self) -> &AskPlace {
        &self.place
    }

    pub fn shown(&self) -> Option<&Ask> {
        let shown = self.place.shown()?;
        self.asks.iter().find(|ask| ask.id() == shown)
    }

    /// What the card says of the ask shown.
    fn says(&self) -> Shown {
        self.shown().map(Ask::shown).unwrap_or_default()
    }

    fn shown_question(&self) -> Option<&Question> {
        match self.shown()? {
            Ask::Question(question) | Ask::Browser(question) => Some(question),
            _ => None,
        }
    }

    pub fn failed(&self) -> Option<&str> {
        self.failed.as_ref().map(|failed| failed.words.as_str())
    }

    fn shown_prefix(&self) -> Option<&str> {
        self.prefixes.get(self.shown()?.id()).map(String::as_str)
    }

    fn saved_prefix(&self) -> Option<&str> {
        self.scope.as_ref()?;
        self.shown_prefix()
    }

    /// Keeps what's written and picked for the question at `at`: picks by their places, so what
    /// they say stays out of the file.
    fn keep_draft(&self, at: usize, cx: &mut App) {
        let Some(asked) = self.shown_question().and_then(|question| question.questions.get(at)) else { return };
        let Some(prefix) = self.saved_prefix().filter(|_| asked.masked.is_none()) else { return };
        let draft = self.drafts.get(&asked.key);
        let picked: Vec<String> = asked.options.iter().enumerate().filter(|(_, option)| draft.is_some_and(|draft| draft.picked.contains(&option.value))).map(|(n, _)| n.to_string()).collect();
        crate::unsent::keep_words(format!("{prefix}{at}"), draft.map_or("", |draft| draft.written.as_str()), cx);
        crate::unsent::keep_words(format!("{prefix}{at}:picked"), &picked.join(","), cx);
    }

    fn key_offer(&self) -> Option<kuvo_box::asks::AddItem> {
        let Ask::Vault(vault) = self.shown()? else { return None };
        vault.choices.last().filter(|choice| choice.answer == "reject")?;
        vault.entry()
    }

    /// The ask shown is another: its fields, with what was written and picked in it before.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.refocus = true;
        self.scroll = gpui::ScrollHandle::new();
        self.presentation = self.presentation.wrapping_add(1);
        self.quiet_since = Some(cx.background_executor().now());
        self.pressed = None;
        // (Why something wasn't saved stays said, also where that came while another was looked at.)
        if !self.asks.iter().any(|ask| matches!(ask, Ask::Vault(vault) if vault.save_item.is_some() && self.failed_for.as_deref() == Some(ask.id()))) {
            self.failed = None;
        }
        self.proposing = self.proposing(cx);
        let held = self.shown().and_then(|ask| self.held.iter().position(|(held, _)| same_fields(held, ask))).map(|at| self.held.swap_remove(at).1).unwrap_or_else(|| Held {
            key: self.key_offer().filter(|_| self.client.local_vault().is_some()).map(|offer| key::KeyFields::new(&offer, cx)),
            controls: self.integration_controls(cx),
            folder: self.folder_field(cx),
            saved: vault::Saved::default(),
            instead: None,
        });
        self.key = held.key;
        self.controls = held.controls;
        self.folder = held.folder;
        self.saved = held.saved;
        self.instead = held.instead.is_some();
        self.words.update(cx, |field, cx| field.set_text(held.instead.unwrap_or_default(), cx));
        self.at = 0;
        self.drafts.clear();
        self.lines.clear();
        let Some(question) = self.shown_question().cloned() else { return };
        let prefix = self.saved_prefix().map(str::to_owned);
        for (at, asked) in question.questions.iter().enumerate() {
            let kept = |part: &str, cx: &App| crate::unsent::words(&format!("{}{at}{part}", prefix.as_ref()?), cx);
            let draft = QuestionDraft {
                written: kept("", cx).or_else(|| asked.picked.clone().filter(|picked| asked.options.iter().all(|option| option.value != *picked))).filter(|_| asked.custom).unwrap_or_default(),
                picked: kept(":picked", cx).or_else(|| {
                    // (By its place, as a draft keeps it.)
                    let picked = asked.picked.as_ref()?;
                    asked.options.iter().position(|option| option.value == *picked).map(|n| n.to_string())
                }).unwrap_or_default().split(',').filter_map(|n| Some(asked.options.get(n.parse::<usize>().ok()?)?.value.clone())).collect(),
            };
            if asked.custom {
                self.lines.insert(at, self.line(at, asked, draft.written.clone(), cx));
            }
            if draft.answered() {
                self.drafts.insert(asked.key.clone(), draft);
            }
        }
        self.at = self.unanswered(0).unwrap_or(0);
    }

    /// The line for the person's own words to the question at `at`.
    fn line(&self, at: usize, asked: &kuvo_box::asks::Asked, written: String, cx: &mut Context<Self>) -> Line {
        let open = asked.options.is_empty() || !written.is_empty();
        let masked = asked.masked.unwrap_or(false);
        let name = asked.question.clone();
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).within(name).in_frame().submits_on_enter(true).placeholder(if asked.masked.is_some() { "" } else { "Write your answer" });
            field.set_masked(masked, cx);
            field.set_text(written, cx);
            field
        });
        let changes = cx.subscribe(&field, move |this: &mut AskCard, field, event: &TextFieldEvent, cx| match event {
            // (No sooner than its keys would.)
            TextFieldEvent::Submit(_) if this.takes_keys(cx) => {
                this.at = at;
                this.onward(cx);
            }
            TextFieldEvent::Submit(_) => {}
            TextFieldEvent::Cancel => this.fold(cx),
            TextFieldEvent::Changed => {
                let Some(asked) = this.shown_question().and_then(|question| question.questions.get(at)) else { return };
                let (key, multiple, text) = (asked.key.clone(), asked.multiple, field.read(cx).text().to_owned());
                let draft = this.drafts.entry(key).or_default();
                // (Also said as its text is set here.)
                if draft.written == text {
                    return;
                }
                draft.written = text;
                if !multiple && !draft.written.trim().is_empty() {
                    draft.picked.clear();
                }
                this.at = at;
                this.keep_draft(at, cx);
                cx.notify();
            }
        });
        Line { field, open, _changes: changes }
    }

    /// Pages to the ask at `index`. What was typed in the one before is there as it's shown again.
    pub fn show(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.place.count() || self.place.index() == Some(index) {
            return;
        }
        if let Some(ask) = self.shown().cloned() {
            let held = Held {
                key: self.key.take(),
                controls: std::mem::take(&mut self.controls),
                folder: self.folder.take(),
                saved: std::mem::take(&mut self.saved),
                instead: self.instead.then(|| self.words.read(cx).text().to_owned()),
            };
            self.held.retain(|(other, _)| other.id() != ask.id());
            self.held.push((ask, held));
        }
        self.place.show(index);
        self.reset(cx);
        cx.notify();
    }

    /// Sends `answer` for the ask shown; once the box has it, it's gone from here (the box's next
    /// word says what waits).
    fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some(ask) = self.place.shown().map(str::to_owned) else { return };
        if self.still() {
            return;
        }
        if let Some(fields) = &self.key {
            fields.clear(cx);
        }
        self.answering = Some(ask.clone());
        // (Its buttons and fields rest meanwhile: the keyboard waits on the card.)
        self.refocus = true;
        self.failed = None;
        cx.notify();
        let prefix = self.prefixes.get(&ask).cloned();
        let (client, session, answers, id) = (self.client.clone(), self.session.clone(), self.answers.clone(), ask.clone());
        let task = cx.background_executor().spawn(async move {
            match answers {
                Some(answers) => answers(&id, &answer),
                None => client.answer_ask(&session, &id, &answer),
            }
        });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // A late reply must not remove a replacement question's new draft.
                if this.prefixes.get(&ask) != prefix.as_ref() {
                    this.answering = None;
                    this.proposal_answering(cx);
                    cx.notify();
                    return;
                }
                this.answered(&ask, result, cx);
            }).ok();
        }));
    }

    fn answered(&mut self, ask: &str, result: kuvo_box::Result<()>, cx: &mut Context<Self>) {
        self.answering = None;
        let pressed = self.pressed.take();
        match result {
            // (Answered meanwhile elsewhere: gone all the same.)
            // The Mac keeps the request live through Open and Open Again. Its stream
            // supplies the next state, including when another computer answers first.
            Ok(()) if self.asks.iter().any(|each| each.id() == ask && each.shown().about == "macPermission") => {}
            Ok(()) => self.drop_ask(ask, cx),
            // (One given already can't have gone: why it can't be changed is said.)
            Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 404 && !self.is_changing(ask) => self.drop_ask(ask, cx),
            Err(error) => {
                self.failed = Some(self.unanswered_for(&error));
                self.failed_for = Some(ask.to_owned());
                self.failed_press = pressed;
                if self.place.shown() == Some(ask) {
                    self.proposal_refused(&error, cx);
                }
            }
        }
        cx.notify();
    }

    fn drop_ask(&mut self, ask: &str, cx: &mut Context<Self>) {
        if let Some(prefix) = self.prefixes.remove(ask) && self.scope.is_some() {
            crate::unsent::forget_words(&prefix, |_| false, cx);
        }
        let before = self.asks.len();
        if self.is_changing(ask) { self.changing = None; }
        self.asks.retain(|each| each.id() != ask);
        if self.taken_back.as_deref() == Some(ask) { self.taken_back = None; }
        self.as_told &= self.asks.len() == before;
        let before = self.place.shown().map(str::to_owned);
        self.place.update(self.asks.iter().map(|ask| ask.id().to_owned()).collect());
        if self.place.shown() != before.as_deref() {
            self.reset(cx);
            self.follows(cx);
        }
    }

    /// Asks `question` again, which the person answered, with that answer picked.
    pub fn change(&mut self, question: Question, window: &mut Window, cx: &mut Context<Self>) {
        if self.answering.is_some() {
            return;
        }
        if let Some(before) = self.changing.take() {
            self.drop_ask(&before.id, cx);
        }
        let id = question.id.clone();
        self.asks.insert(0, Ask::Question(question.clone()));
        self.changing = Some(question);
        self.as_told = false;
        self.place.update(self.asks.iter().map(|ask| ask.id().to_owned()).collect());
        if self.place.shown() == Some(id.as_str()) { self.reset(cx); } else { self.show(0, cx); }
        self.moved_on = None;
        self.open(window, cx);
    }

    fn is_changing(&self, ask: &str) -> bool {
        self.changing.as_ref().is_some_and(|question| question.id == ask)
    }

    /// Whether the card just moved on from one that was answered.
    fn settles(&self, cx: &App) -> bool {
        self.moved_on.is_some_and(|since| cx.background_executor().now().saturating_duration_since(since) < SETTLES)
    }

    /// The numbered answers of the ask shown, as this app offers them: a permission's, or those of
    /// what the box asks itself.
    fn choices(&self) -> Vec<Choice> {
        match self.shown() {
            Some(Ask::Permission(permission)) => permission.choices.clone(),
            Some(Ask::Vault(vault)) => self.saved.choices(vault),
            _ => Vec::new(),
        }
    }

    /// An answer picked (a permission's, or one of what the box asks itself): Instead opens the
    /// line for your words first.
    pub fn choose(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.choices();
        let Some(choice) = choices.get(at).filter(|_| !self.rests()) else { return };
        if choice.answer == "instead" {
            self.instead = true;
            window.focus(&self.words.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        if self.answering.is_some() {
            return;
        }
        self.pressed = Some(choice_id(choice));
        let Some(answer) = self.with_folder(Answer::choice(choice), cx) else { return };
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
                        this.failed = Some("Kuvo couldn’t make sure it’s you, so nothing was allowed from now on.".to_owned().into());
                        this.failed_for = Some(ask);
                        cx.notify();
                    }
                }
            }).ok();
        }));
    }

    /// The answer at `n` of the question at `at`. Where that's all the card asks, it's answered;
    /// one of several stays to be changed until Answer.
    pub fn pick(&mut self, at: usize, n: usize, cx: &mut Context<Self>) {
        let Some(question) = self.shown_question().cloned() else { return };
        let Some((asked, option)) = question.questions.get(at).and_then(|asked| Some((asked, asked.options.get(n)?))) else { return };
        // (While its computer is away it's picked, and sent once that's back.)
        if self.answering.is_some() || self.is_taken_back() || self.rests() && question.questions.len() == 1 && !asked.multiple {
            return;
        }
        self.at = at;
        let value = option.value.clone();
        let draft = self.drafts.entry(asked.key.clone()).or_default();
        if asked.multiple {
            if let Some(was) = draft.picked.iter().position(|picked| picked == &value) {
                draft.picked.remove(was);
            } else {
                draft.picked.push(value);
            }
        } else {
            draft.picked = vec![value];
            draft.written.clear();
            if let Some(line) = self.lines.get_mut(&at) {
                line.open = asked.options.is_empty();
                line.field.update(cx, |field, cx| field.set_text("", cx));
            }
        }
        self.keep_draft(at, cx);
        if !asked.multiple {
            if question.questions.len() == 1 {
                self.pressed = Some("ask-answer".into());
                self.submit(cx);
            } else {
                self.at = self.unanswered(at).unwrap_or(at);
                self.scroll.scroll_to_item(self.at);
            }
        }
        cx.notify();
    }

    /// Opens the line for the person's own words to the question at `at`.
    pub fn write_own(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.lines.get_mut(&at) else { return };
        line.open = true;
        window.focus(&line.field.focus_handle(cx), cx);
        self.at = at;
        cx.notify();
    }

    /// The first question still open, from `at` on and then from the start.
    fn unanswered(&self, at: usize) -> Option<usize> {
        let questions = &self.shown_question()?.questions;
        (at..questions.len()).chain(0..at).find(|n| !self.answered_question(&questions[*n].key))
    }

    /// Return: to the next question still open, or the answer where none is (or this one is left
    /// open).
    fn onward(&mut self, cx: &mut Context<Self>) {
        let here = self.shown_question().and_then(|question| question.questions.get(self.at)).is_some_and(|asked| self.answered_question(&asked.key));
        match self.unanswered(self.at).filter(|_| here) {
            Some(next) => {
                self.at = next;
                self.scroll.scroll_to_item(next);
                self.quiet_since = Some(cx.background_executor().now());
                self.refocus = true;
                cx.notify();
            }
            None => self.submit(cx),
        }
    }

    /// Sends what's answered; a question left open is left out.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.can_go() {
            return;
        }
        let Some(question) = self.shown_question() else { return };
        let answers: Vec<_> = question.questions.iter().filter_map(|asked| {
            let draft = self.drafts.get(&asked.key).filter(|draft| draft.answered())?;
            let values = if asked.masked.is_some() { vec![draft.written.clone()] } else { draft.values() };
            Some((asked.key.clone(), values, asked.multiple))
        }).collect();
        self.answer(Answer::questions(answers), cx);
    }

    fn answered_question(&self, key: &str) -> bool {
        self.drafts.get(key).is_some_and(QuestionDraft::answered)
    }

    fn can_go(&self) -> bool {
        !self.still() && self.shown_question().is_some_and(|question| {
            question.questions.iter().any(|asked| self.answered_question(&asked.key)) && question.questions.iter().all(|asked| !asked.required || self.answered_question(&asked.key))
        })
    }

    /// Puts the ask away unanswered.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        // (The answer it was asked again for stays as it is.)
        if let Some(changing) = self.changing.clone().filter(|question| self.place.shown() == Some(question.id.as_str())) {
            if self.answering.is_none() {
                self.drop_ask(&changing.id, cx);
                cx.notify();
            }
            return;
        }
        self.pressed = Some("ask-dismiss".into());
        self.answer(Answer::dismiss(), cx);
    }

    fn close_instead(&mut self, cx: &mut Context<Self>) {
        self.instead = false;
        self.refocus = true;
        cx.notify();
    }

    fn submit_words(&mut self, cx: &mut Context<Self>) {
        // Return in its line answers as the button would, and no sooner than its keys.
        if !self.takes_keys(cx) || !self.instead {
            return;
        }
        let words = self.words.read(cx).text().trim().to_owned();
        if !words.is_empty() {
            self.answer(Answer::permission("instead", Some(words)), cx);
        }
    }

    /// Where the keyboard goes as the person comes to the card: the field, where that's all there
    /// is to answer with.
    fn first_focus(&self, cx: &App) -> FocusHandle {
        if self.answering.is_some() {
            return self.focus.clone();
        }
        if self.instead {
            return self.words.focus_handle(cx);
        }
        if let Some(key) = self.key.as_ref().filter(|_| self.entering()) {
            return key.first(cx);
        }
        let written = self.shown_question().and_then(|question| question.questions.get(self.at)).filter(|asked| asked.options.is_empty());
        written.and_then(|_| self.lines.get(&self.at)).map_or_else(|| self.focus.clone(), |line| line.field.focus_handle(cx))
    }

    /// Whether the keyboard is in one of its fields: what's typed there is words, never an answer.
    fn in_field(&self, window: &Window, cx: &App) -> bool {
        let focused = |field: &Entity<TextField>| field.focus_handle(cx).is_focused(window);
        focused(&self.words) || self.lines.values().any(|line| focused(&line.field)) || self.folder.as_ref().is_some_and(focused)
            || self.key.as_ref().is_some_and(|fields| fields.focused(window, cx)) || self.saved.search().is_some_and(focused)
            || self.controls.iter().any(|control| control.editor().is_some_and(focused)) || self.proposing.as_ref().is_some_and(|proposing| proposing.focused(window, cx))
    }

    /// Escape folds it, Tab walks its buttons, number keys pick a question's answers, and Return
    /// gives the answer its box marks, never one it doesn't.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.folded { return; }
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if kuvo_ui::tab_order::moves_focus(event, window, cx) { return; }
        if modifiers.modified() { return; }
        if key == "escape" {
            if !self.row_closed(cx) { self.fold(cx); }
            cx.stop_propagation();
            return;
        }
        if self.in_field(window, cx) { return; }
        if self.scroll_project(key) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let digit = key.parse::<usize>().ok().filter(|_| key.len() == 1 && key != "0");
        // (On one of its buttons, Return is that button's.)
        let enter = key == "enter" && self.focus.is_focused(window);
        if key == "enter" && !enter { return; }
        // Any other key is typing: the answers wait again.
        if digit.is_none() && !enter {
            self.quiet_since = Some(cx.background_executor().now());
            return;
        }
        // A key held down, or pressed before the card has been still a moment, answers nothing.
        if event.is_held || !self.takes_keys(cx) {
            cx.stop_propagation();
            return;
        }
        match self.shown().cloned() {
            Some(Ask::Permission(_)) if enter && !self.instead && self.page_first(cx) => self.open_page(window, cx),
            Some(ask @ (Ask::Permission(_) | Ask::Vault(_))) if enter && !self.instead => {
                let choices = self.choices();
                let marked = ask.keys().and_then(|keys| keys.of(key)).filter(|answer| *answer != "always");
                let Some(at) = marked.and_then(|answer| choices.iter().position(|choice| choice.answer == answer)) else { return };
                self.choose(at, window, cx);
            }
            Some(Ask::Question(_) | Ask::Browser(_)) if enter => self.onward(cx),
            Some(Ask::Question(question)) => {
                let Some(n) = digit else { return };
                if n == question.questions.get(self.at).map_or(0, |asked| asked.options.len()) + 1 {
                    self.write_own(self.at, window, cx);
                } else {
                    self.pick(self.at, n - 1, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn failure(&self) -> Option<rest::Failed> {
        self.failed.clone().filter(|_| self.failed_for.as_deref() == self.place.shown())
    }
}

impl Render for AskCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shown().is_none() {
            return div().into_any_element();
        }
        if self.folded {
            return self.fold_line(cx);
        }
        // Moved on while one of its fields or buttons had the keyboard.
        if std::mem::take(&mut self.refocus) && self.focus.contains_focused(window, cx) {
            window.focus(&self.first_focus(cx), cx);
        }
        let card = match self.shown().cloned() {
            Some(Ask::Project { .. }) => self.project_frame(window, cx).into_any_element(),
            Some(Ask::Permission(permission)) => self.permission(&permission, window, cx).into_any_element(),
            Some(Ask::Question(question) | Ask::Browser(question)) => self.question(&question, window, cx).into_any_element(),
            Some(Ask::Vault(vault)) => self.vault(&vault, window, cx).into_any_element(),
            Some(Ask::Elicitation(ask)) => self.integration(&ask, window, cx).into_any_element(),
            Some(Ask::Other { proposal: Some(_), .. }) => self.proposal_card(window, cx).unwrap_or_else(|| div().into_any_element()),
            Some(Ask::Other { dismiss, .. }) => self.other(dismiss, window, cx).into_any_element(),
            Some(Ask::Unknown) | None => div().into_any_element(),
        };
        let name = self.shown().map(|ask| ask.shown().title).unwrap_or_default();
        self.keys_in = self.focus.contains_focused(window, cx);
        let selector = self.named("ask-card");
        div()
            // (A press begun on one ask is never the next one's.)
            .id(("ask-card", self.presentation))
            .debug_selector(move || selector)
            .role(gpui::Role::Group)
            .aria_label(name)
            .key_context("AskCard")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.key_down(event, window, cx)))
            .on_hover(cx.listener(|this, on: &bool, _, _| this.pointed = *on))
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.proposal_seen(cx);
                if this.settles(cx) { cx.stop_propagation(); }
            }))
            .min_h_0()
            .flex()
            .flex_col()
            .child(card)
            .into_any_element()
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
    fn opening_settings_keeps_the_permission_card_until_the_mac_confirms(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| crate::unsent::init(folder.path().to_owned(), None, cx));
        let client = BoxClient::new(crate::stand_in::StandIn::new(crate::stand_in::Replies::Never));
        let card = cx.new(|cx| AskCard::new(client, "ses_mac".into(), Some("one"), cx));
        let asking = |title: &str| serde_json::from_value(serde_json::json!({ "asks": [{
            "kind":"permission", "session":"ses_mac", "id":"mac_one", "posted":true,
            "title":"Allow Screen Recording on Studio?", "message":null, "command":null,
            "shown":{"title":"Allow Screen Recording on Studio?", "about":"macPermission", "waits":true},
            "choices":[{"answer":"once","title":title}, {"answer":"reject","title":"Not Now"}]
        }] })).unwrap();
        card.update(cx, |card, cx| {
            card.take(asking("Open System Settings"), cx);
            assert!(card.is_asking());
            card.pressed = Some(choice_id(&card.choices()[0]));
            // The changed ask and the reply may reach the app in either order.
            card.take(asking("Open Again"), cx);
            card.answered("mac_one", Ok(()), cx);
            assert_eq!(card.choices()[0].title, "Open Again");
            card.answered("mac_one", Ok(()), cx);
            assert!(card.is_asking());
            card.take(Asks { asks: vec![], unreadable: None, undos: vec![] }, cx);
            assert!(!card.is_asking());
        });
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
                card.lines[&0].field.update(cx, |field, cx| field.set_text("half an answer".to_owned(), cx));
            });
            card.update(cx, |card, cx| {
                let refused = kuvo_box::Refusal::from_answer(503, br#"{"message":"The engine isn't answering."}"#);
                card.answered("frm_cms", Err(kuvo_box::Error::Refused(refused)), cx);
                assert!(card.is_asking());
                let incomplete = Asks { asks: vec![], unreadable: Some("Couldn't read the vault's requests.".into()), undos: vec![] };
                card.take_for(incomplete, group, cx);
                assert!(!card.is_asking());
            });
            card.update(cx, |card, cx| {
                card.take_for(waiting(), group, cx);
                assert_eq!(card.lines[&0].field.read(cx).text(), "half an answer");
                let gone = kuvo_box::Refusal::from_answer(404, br#"{"message":"It isn't waiting any more."}"#);
                card.answered("frm_cms", Err(kuvo_box::Error::Refused(gone)), cx);
                card.take_for(waiting(), group, cx);
                assert!(card.lines[&0].field.read(cx).text().is_empty());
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
