//! The composer: the text field, the model and effort chips, and Send (Stop while a run is under
//! way and nothing's written). What's written goes to the box through `kuvo_box`'s draft send, as a
//! message for the agent, whatever it starts with. "@" offers what the box suggests as you
//! type.
//!
//! In a new conversation (the landing view) Send starts it on the box, in the project picked, then
//! sends the same way.

use kuvo_ui::Raised as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, PathPromptOptions, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, actions, div, prelude::FluentBuilder as _, px,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::model_picker::{Catalog, ModelPicker};
use crate::unsent::Written;
use crate::yours::SendWith;

use kuvo_box::queue::{DeliveryBox, Item};
use kuvo_box::approval::{Approval, Here, Picked, Shown};
use kuvo_box::client::DraftReceiptStatus;
use kuvo_box::models::{ModelState, Offered, OfferedFor, OfferedModel, RunsOnComputer, Side, StartHow, StartIn, Starred, effort_beside};
use kuvo_box::typed::ModelRef;
use kuvo_box::mentions::{BotFace, Mention};
use kuvo_box::session_context::{ContextSize, short_tokens};
use kuvo_box::quoting::{self, Quote};
use kuvo_box::parts::{Delivery, File};
use kuvo_box::{BoxClient, Draft, Sent, Where};
use kuvo_ui::text_field::{AtomsRemoved, PastEdge};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, Pasted, StyledType, TextField, TextFieldEvent, TypeSize,
    menu::{Menu, MenuEntry, PopoverMenu, PopoverMenuHandle},
    theme::{radius, space},
};

actions!(composer, [ListNext, ListPrevious, ListPick, ListDismiss, CommandEnter, QueueWithShift, ChooseModel]);

mod editing;
pub mod dock;
pub mod history;
mod names;
mod sign_in_bar;
mod suggested;
pub mod tiles;

const CONTEXT: &str = "Composer";
const FULL_ACCESS_CONFIRMATION: &str = "A conversation in Full Access runs every command and never asks you, so a mistake can reach anything you can: your keys, other projects, your accounts.";
const LIST: &str = "MentionList";
/// How long before what the box couldn't say of its models is asked again, at first and at most.
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MOST: Duration = Duration::from_secs(30);
/// How long typing a mention pauses before the box is asked what it suggests.
const MENTION_PAUSE: Duration = Duration::from_millis(150);
/// How many of the list's offers show at once (the rest scroll).
const LIST_MOST: usize = 8;

/// The composer's shortcuts and the keys the mention list takes ahead of the field.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-enter", CommandEnter, Some(CONTEXT)),
        KeyBinding::new("cmd-shift-enter", QueueWithShift, Some(CONTEXT)),
        KeyBinding::new("cmd-shift-m", ChooseModel, Some(CONTEXT)),
    ]);
    let context = format!("{LIST} > {}", kuvo_ui::text_field::CONTEXT);
    let context = Some(context.as_str());
    cx.bind_keys([
        KeyBinding::new("down", ListNext, context),
        KeyBinding::new("up", ListPrevious, context),
        KeyBinding::new("tab", ListPick, context),
        KeyBinding::new("enter", ListPick, context),
        KeyBinding::new("escape", ListDismiss, context),
    ]);
    suggested::bind_keys(cx);
}

/// How a conversation's Runs on takes it to another computer: the moves it asks, and the computer
/// it's on where it isn't this window's own.
#[derive(Clone)]
pub(crate) struct Goes {
    pub moves: Entity<crate::moves::MovesView>,
    pub source: Option<crate::moves::RemoteSource>,
    /// It's in a project: only where its computer can take the files along.
    pub project: bool,
}

/// Where what's written goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A conversation on the box.
    Session { id: String, place: Where },
    /// A new one, started in a project (or as a chat) when it's sent.
    New(StartIn),
    /// A bot not made yet: New Bot makes it from what's written, which stays here until it's made.
    NewBot,
    /// A group chat: its page sends commands and keeps the draft until the host acknowledges it.
    GroupChat { id: String },
}

/// A new message goes to the agent at its next step or waits for the run to finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendAs {
    Steer,
    Queue,
}

/// The placeholder while the agent works: what Send does then (Steer, whichever key sends).
const WHILE_RUNNING: &str = "Sent to the agent at its next step…";
const WHILE_RUNNING_QUEUES: &str = "Sent to the agent when it finishes…";

/// A conversation's model that can't run where it is, as its box says ([`Composer::unavailable`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Unavailable {
    /// Beside its name on the chip: "not signed in here".
    pub said: String,
    /// Why a message on it can't go, and what to do, in its box's words.
    pub why: String,
    /// What to offer doing about it ("Sign In"), where its box offers one.
    pub action: Option<kuvo_box::models::Action>,
}

impl Unavailable {
    /// A conversation's model as its box says it (`state`), where it can't run on the computer the
    /// conversation is on: that computer named by `on` (none: this one, "here"). The composer's
    /// chip and a side chat's say it alike. None where it runs, or where it's to be chosen.
    pub fn of(state: &kuvo_box::models::ModelState, on: Option<&str>) -> Option<Unavailable> {
        if state.runs || state.choose || state.model.is_none() {
            return None;
        }
        let why = state.refusal.clone()?;
        // BOX-NEEDED: the chip's few words for what's missing; the box says only which it is
        // (`missing`) and its sentence (`refusal`) for now.
        let what = match state.missing.as_deref() {
            Some("signIn") => "not signed in",
            Some("install") => "not installed",
            Some("key") => "no key",
            Some("removed") => "removed",
            _ => "can’t run",
        };
        let said = match on {
            Some(name) => format!("{what} on {name}"),
            None => format!("{what} here"),
        };
        Some(Unavailable { said, why, action: state.action.clone().filter(|action| action.kind != "choose") })
    }

    /// As the model chip says it: beside the name, and its box's words on hover.
    pub fn on_chip(self) -> (String, SharedString) {
        (self.said, self.why.into())
    }
}

/// What the new conversation inherits from the composer that started it.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionStart {
    pub session: String,
    pub folder: Option<String>,
    pub project: Option<String>,
    pub computer: Option<String>,
    pub first: Draft,
    pub files: Vec<PathBuf>,
    pub provider: Option<String>,
}

/// What the composer tells its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum ComposerEvent {
    /// Give the first draft to the new conversation's composer for delivery.
    Started(SessionStart),
    /// Another computer was picked in Runs on (none: this one): where a new one starts is that
    /// computer's to offer.
    RunsOn(Option<String>),
    /// The user sent a new message here, before any delivery updates.
    Submitted,
    /// Stop was pressed. (A group chat's is its view's to do.)
    StopRequested,
    /// Its conversation's queue goes on, from the bar of a sign-in that was refused again.
    Resume,
    /// Your accounts, where its model's agent is signed in to (or installed, or given a key): at
    /// one of them, where it's known which.
    Accounts(Option<crate::rings::Accounts>),
    /// The plans of the computer it runs on, to sign in to another.
    Plans(crate::plan_list::PlansAsked),
    /// What's on its way from here changed (`outgoing`): the conversation draws it again.
    Outgoing,
}

/// A message sent from here, drawn in its conversation at once as your message (0.7's "Sending"
/// bubble) until its box's copy, made under the same id, takes its place; one that couldn't go
/// stays there, saying why, with Retry. This is the client's own record of what it sent
/// (PROTOCOL.md, "The queue": the in-flight record stays with the client that sends it).
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub id: String,
    /// As written.
    pub words: String,
    pub files: Vec<PathBuf>,
    /// Why it couldn't go, once it couldn't.
    pub failed: Option<String>,
    /// Its box took it: it's the agent's to read, at its next step.
    pub taken: bool,
    /// The conversation has its copy, which came without its files: they show under it.
    pub arrived: bool,
    receipt_pending: bool,
    /// The last row that stood for this draft. The composer survives closing
    /// and reopening the conversation, so a steer or edit survives that too.
    pub(crate) at_box: Option<std::sync::Arc<Item>>,
    /// Sent for after the run while there was something to wait for (a run, a queue): it goes to
    /// the queue over the composer. (With nothing, its box sends it at once.)
    for_queue: bool,
    /// What goes again, under the same id (the box takes one id once).
    draft: Draft,
    /// Each file's name as the words write it, kept for it coming back (Edit).
    names: Vec<(PathBuf, String)>,
    /// Still here, its computer not answering: it goes by itself once it does (Edit and Remove
    /// meanwhile).
    pub held: bool,
}

/// A message to go to its conversation's box, in the order written: one at a time, each asked
/// again under its id until its box takes it (or you remove it). Its box's queue and delivery
/// do the rest (docs/architecture/message-delivery.md, rule 1).
#[derive(Clone)]
struct Going {
    session: String,
    draft: Draft,
    files: Vec<PathBuf>,
    carried: std::sync::Arc<std::sync::OnceLock<Vec<File>>>,
    /// Each file's name as the words write it.
    names: Vec<(PathBuf, String)>,
}

/// Why a send didn't go this time: its box said no (it won't take it, however often it's asked),
/// or the way to it didn't answer (it's asked again).
enum NotNow {
    Refused(String),
    Unanswered,
}

impl Outgoing {
    /// Sent for after the run and not handed to the agent yet: it's drawn in the queue over the
    /// composer from the moment it's sent, not in the conversation.
    pub fn is_queued(&self) -> bool {
        self.for_queue
    }

    /// What was pasted in what was typed, where it is in the words it shows: after what it replies to.
    pub fn pasted(&self) -> Vec<kuvo_box::parts::Pasted> {
        kuvo_box::parts::pasted_for(&self.draft.text, &self.words, &self.draft.pasted)
    }
}

/// A reply being written to a part of the conversation, in its box beside what's quoted, before
/// it joins the message as a quote (`commit_reply`). Pictures pasted or dropped in it go with the
/// message, named in the reply as the composer's own are.
struct Reply {
    /// Which reply it is: a picture still being kept for one that's gone goes with the message.
    id: u64,
    text: String,
    field: Entity<TextField>,
    /// Its pictures and files, after the composer's own (`attached`) in the pictures' numbering.
    attached: Vec<PathBuf>,
    _events: [Subscription; 3],
}

/// What the chips show, as the box says it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Models {
    /// What its box says of the conversation's model.
    pub state: Option<ModelState>,
    /// What the box offers (`kuvo/models/offered`): each model with its side and efforts, and where
    /// a new conversation starts.
    pub offered: Option<Offered>,
}

/// A line under the composer: what the box did with a typed text, or what this app can't do yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: SharedString,
    pub warning: bool,
}

/// One of the mention list's offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub name: String,
    pub summary: String,
    pub bot: Option<BotFace>,
    pub icon: Option<IconName>,
}

pub struct Composer {
    client: BoxClient,
    delivery_box: DeliveryBox,
    delivery_line: Option<String>,
    /// Its conversation's computer not answering (its last copy shown), said while no line about
    /// its messages is.
    away_line: Option<String>,
    /// The window's box, where another computer's is reached from: a new conversation's composer
    /// turns to the box of the computer picked in Runs on (`client`), and back.
    home: BoxClient,
    /// Runs on, as the nearest box says it (one computer alone: no chip), and when that was.
    runs_on: Vec<RunsOnComputer>,
    runs_on_now: f64,
    /// How a conversation goes to another computer from here (none: it can't, a bot's say).
    goes: Option<Goes>,
    /// The computer picked in Runs on, by its key (none: this one).
    on: Option<String>,
    runs_on_menu: PopoverMenuHandle,
    target: Target,
    /// The computer a new conversation's words are kept for ([`Composer::set_new_on`]).
    new_on: Option<String>,
    field: Entity<TextField>,
    field_held: bool,
    /// Whether the conversation has a run under way (Send turns to Stop with nothing written).
    running: bool,
    /// Which run that is, as its box says: what Stop names, so one pressed as it ends never stops
    /// the next.
    turn: Option<String>,
    sending: bool,
    /// What starts a conversation or goes to a group chat now, until its box has it.
    starting: Option<Written>,
    /// The message on its way to the conversation's box (or waiting to be asked again), for Stop
    /// to take with it.
    on_its_way: Option<String>,
    /// What's still to go, in order, after the one on its way.
    to_go: std::collections::VecDeque<Going>,
    /// The conversation's computer isn't answering: one quiet line says so until it does.
    unanswered: bool,
    /// New queued messages follow any already waiting, even with nothing running.
    has_queue: bool,
    /// Whether the agent takes nothing while it works, as its box says: Send queues for after it.
    only_queues: bool,
    /// The model picker, open from its chip or ⇧⌘M.
    model_menu: PopoverMenuHandle,
    /// What the picker offers, worked out once for what the box last said.
    catalog: Option<Arc<Catalog>>,
    // The session header’s selection, when the box cannot yet say its readiness.
    header_model: Option<ModelRef>,
    /// The provider sent with the start, for the working line until this session's model arrives.
    first_provider: Option<String>,
    // The last name reported for that model; not part of the picker’s selectable catalog.
    last_model_name: Option<(ModelRef, String)>,
    model_unread: bool,
    model_read_pending: bool,
    /// Said by the open picker while its computer is woken for a list never read here, or that it
    /// didn't wake.
    models_wake: Option<SharedString>,
    models_unwoken: bool,
    _models_wake: Option<Task<()>>,
    deferred_context: Option<Option<ContextSize>>,
    /// Messages sent from here that the conversation doesn't have yet, in the order sent.
    outgoing: Vec<Outgoing>,
    /// Those taken back before they went, by their message.
    taken_back: HashSet<String>,
    /// Queue drafts already restored here while their acknowledgement is outstanding.
    restored_queue_receipts: HashSet<String>,
    /// Whether it reads the box by itself (the app), or shows what it's handed (tests and shots).
    live: bool,
    models: Models,
    /// Only a user's pick. Until then the current catalog supplies the starting model.
    picked: Option<ModelRef>,
    /// The conversation's folder, where its project's own settings may add models (`set_folder`).
    folder: Option<String>,
    /// Which read of the models is the latest: an older one coming back late is left.
    reads: u64,
    /// How long before what the box couldn't say is asked again (longer each time).
    retry: Duration,
    retrying: Option<Task<()>>,
    /// Whether the box couldn't say all of it last time: asked again in a while, while it's shown.
    unsaid: bool,
    /// A model picked whose change hasn't come back yet: what's said of another meanwhile is left
    /// (as KuvoClient's `SessionModelState.isAbout`).
    picking: Option<ModelRef>,
    /// Whether it's known where the conversation runs (its engine, or its coding agents' bridge):
    /// its model can't be changed in place until then.
    place_known: bool,
    /// Why where it runs couldn't be found, in its box's words, until it is (its computer not
    /// answering): said in the picker instead of "Finding…".
    place_failed: Option<String>,
    /// Whether it's on screen (a kept conversation's isn't): only then is it asked again.
    shown: bool,
    list_scroll: ScrollHandle,
    list_at: usize,
    /// The text the mention list was put away for (with Escape): it shows again once that changes.
    list_dismissed: Option<String>,
    /// A note said once (what couldn't go, stop or change), until what's written changes.
    note: Option<Note>,
    /// The quiet line, as `quiet_line` last said it.
    quiet: Option<Note>,
    /// What the field held as the note was shown: the note goes once that changes.
    noted: String,
    /// Files and pictures that go with what's written, in the order they were added.
    attached: Vec<PathBuf>,
    /// An item's description (`Composer::item`) in place of a message: the same paste and drop of
    /// files, without a conversation's controls.
    item_editor: bool,
    /// What a test finds it by: an item's description, or a comment on one.
    item_selector: &'static str,
    /// An item's description takes files: only where the item's computer keeps them
    /// (`set_attaching`); with none offered, ⌘V pastes text and nothing can be dropped.
    item_attaching: bool,
    /// Which draft of attachments is the latest: a paste or copy finishing for an earlier one is left.
    attachment_generation: u64,
    /// Files still being picked, pasted or copied into this item draft.
    item_files_pending: usize,
    /// Why one of those couldn't be added, until what waited for it takes it.
    item_files_failed: Option<String>,
    /// Stable keys for attachments in an item description.
    item_keys: Vec<usize>,
    item_key: usize,
    /// What you're replying to (a message, or a part of one), ahead of your words as it's sent,
    /// each with your reply to it, shown as a chip over the field.
    quotes: Vec<Quote>,
    /// A reply being written in its box beside what it quotes, and how many were opened.
    reply: Option<Reply>,
    replies: u64,
    /// The names files are written as in the words ("[crash.log]"), each its file's, as its box
    /// named it; and the chips they're drawn as.
    references: Vec<(PathBuf, String)>,
    names: Rc<std::cell::RefCell<names::Names>>,
    /// The names files coming back are written as already, kept for them where they're free.
    wanted: Vec<(PathBuf, String)>,
    /// What each attachment's tile shows, as its box said it.
    previews: Entity<tiles::Previews>,
    /// Drawn in a conversation or group chat, which says its notices in its own slot, with its
    /// own (#5103); alone (a new conversation's), it says them over itself.
    docked: bool,
    /// A conversation that takes no messages (its box says so): the row offers nothing that sends
    /// or changes anything, and says its model and level as they are.
    read_only: bool,
    /// How full the conversation's context is, as its box last said: the ring in the status slot
    /// while it's idle; and which read of it is the latest.
    context: Option<ContextSize>,
    context_reads: u64,
    /// The keyboard to come back to the field as it's next drawn (a reply added from its box).
    focus_field: bool,
    /// What "@" suggests for the mention being typed (the box's: `sessions.mentions`), and which mention that was; which read of them is the latest.
    mentions: Vec<Mention>,
    mentions_for: Option<String>,
    mention_reads: u64,
    /// A mention's suggestions asked for and not answered yet.
    mention_pending: bool,
    /// The agents and sessions picked from "@"'s list, by what went in the message: the send names
    /// those still in it.
    named: Vec<(String, String)>,
    /// A group chat's members, whom "@" offers.
    group_chat_members: Vec<Mention>,
    /// What the empty field says.
    placeholder: SharedString,
    /// The conversation's mode as its box shows it (a new one's: as this computer's would be).
    approval: Option<Shown>,
    /// This computer's modes, for a new conversation: the one it starts with, unless one's picked.
    here: Option<Here>,
    picked_approval: Option<Approval>,
    /// Which pick of the mode is the latest: an older one's answer coming back late is left.
    approval_picks: u64,
    /// Full Access picked where it isn't confirmed on this computer yet: asked here first.
    confirming_full_access: bool,
    /// The conversation shows that question itself, over what stands on the box.
    full_access_over: bool,
    /// A new conversation in a project starts in a worktree of its own.
    worktree: bool,
    /// The computer it's on, as the Full Access question names it.
    computer: SharedString,
    /// A conversation's computer, where it isn't this window's own box: its key (none: the
    /// window's); and its name for the model chip, where it isn't this computer (none: "here").
    session_on: Option<String>,
    session_on_name: Option<String>,
    /// A waiting message being edited in place (`queue.edit`), and Edit on another asked for
    /// meanwhile.
    /// The sign-in its conversation's queue is held for, and the bar for what it waits for.
    queue_needs: Option<kuvo_box::models::Needs>,
    queue_resumes: Option<kuvo_box::queue::Action>,
    sign_in_bar: Option<sign_in_bar::Bar>,
    /// The next read brings the models to sign in to there: its picker was opened, or nothing it
    /// could start on runs there.
    wants_sign_ins: bool,
    /// Whose models ran there when another plan was asked for.
    before_another: Option<HashSet<String>>,
    editing: Option<editing::Editing>,
    next_edit: Option<editing::NextEdit>,
    /// Its conversation's messages, for ↑ to step back through; and the one brought back, with
    /// what was being written before (`history`).
    history: Option<history::Sent>,
    browsing: Option<history::Browsing>,
    /// Which draft's files are on their way back to it (`bring_back`), and how many reads of them
    /// are still out; how a send asked for meanwhile goes once they're all here.
    files_coming: Option<(u64, usize)>,
    send_when_back: Option<SendAs>,
    /// The next prompt its conversation's box suggests, while it's on screen (`suggested`).
    suggested: suggested::Suggested,
    /// Work outside this editor that can still put a message back into it.
    pending: Rc<()>,
    /// Model and context reads can end with an idle editor. A send or file pick cannot.
    display_reads: Vec<Task<()>>,
    tasks: Vec<Task<()>>,
    _field: Subscription,
    _pasting: Subscription,
    _removing: Subscription,
    _stepping: Subscription,
    /// The key that sends, followed as it's changed in Settings.
    _send_with: Subscription,
    _previews: Subscription,
}

impl EventEmitter<ComposerEvent> for Composer {}

/// Every composer there is, so what's written in one can be found ([`would_lose`]).
#[derive(Default)]
struct Composers(Vec<gpui::WeakEntity<Composer>>);

impl gpui::Global for Composers {}

/// What would be lost if the app went now, in any composer: where each is, where that has a name. What's
/// kept on disk isn't ([`crate::unsent`]).
pub(crate) fn would_lose(window: &Window, cx: &App) -> Vec<Option<SharedString>> {
    let all = cx.try_global::<Composers>().into_iter().flat_map(|all| all.0.iter().filter_map(gpui::WeakEntity::upgrade));
    all.filter(|composer| composer.read(cx).loses(window, cx)).map(|composer| composer.read(cx).field.read(cx).named_in()).collect()
}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Composer {
    /// A composer for `target`. `read`: whether to read what it shows (the model, the efforts)
    /// from the box now.
    pub fn new(client: BoxClient, target: Target, read: bool, cx: &mut Context<Self>) -> Composer {
        Composer::in_folder(client, target, None, read, cx)
    }

    /// The same, for a conversation in `folder` (as its box lists it): what's offered is read
    /// there from the first read (`set_folder`).
    pub fn in_folder(client: BoxClient, target: Target, folder: Option<String>, read: bool, cx: &mut Context<Self>) -> Composer {
        Self::make(client, target, folder, read, None, cx)
    }

    /// Whose words these are, as they're kept on disk ([`crate::unsent`]); none for an item's description or
    /// a comment.
    fn whose(&self) -> Option<String> {
        match &self.target {
            _ if self.item_editor => None,
            Target::Session { id, .. } => Some(id.clone()),
            Target::GroupChat { id } => Some(id.clone()),
            Target::New(StartIn::Side(main)) => Some(format!("side:{main}")),
            Target::New(_) => self.new_on.as_deref().map(crate::unsent::new_on),
            Target::NewBot => Some("new-bot".to_owned()),
        }
    }

    /// A new conversation on `computer`, as the window knows it: what was typed for one is there again.
    pub(crate) fn set_new_on(&mut self, computer: &str, cx: &mut Context<Self>) {
        self.new_on = Some(computer.to_owned());
        self.take_kept(cx);
    }

    fn take_kept(&mut self, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        let Some(whose) = self.whose() else { return };
        // COMPAT(2027-03-11): what was being written to a group chat of 0.7.2 waits under its earlier id.
        let earlier = || crate::group_chats::reference(&whose)?.id.strip_prefix("group_chat_grp").map(|rest| format!("group:grp_{rest}"));
        if let Some(written) = crate::unsent::take(&whose, id, cx).or_else(|| crate::unsent::take(&earlier()?, id, cx)) {
            self.write_again(written, cx);
        }
    }

    fn keep(&self, cx: &mut Context<Self>) {
        if crate::unsent::kept(cx)
            && let Some(whose) = self.whose()
        {
            let (id, written) = (cx.entity_id(), self.written(cx));
            crate::unsent::keep(&whose, id, written, cx);
        }
    }

    /// What's typed and added here that its box doesn't have: what's on its way, then what's written. A
    /// message being changed is there with its changes, after what was written before.
    pub fn written(&self, cx: &App) -> Written {
        let field = self.field.read(cx);
        let pairs = |quotes: &[Quote]| quotes.iter().map(|quote| (quote.text.clone(), quote.response.clone())).collect::<Vec<_>>();
        let mut now = Written {
            words: field.text().to_owned(),
            pasted: field.pasted().into_iter().map(|part| (part.start, part.end)).collect(),
            files: self.attached.clone(),
            names: self.sent_names(&self.attached),
            quotes: pairs(&self.quotes),
        };
        if let Some(reply) = &self.reply {
            let response = reply.field.read(cx).text().to_owned();
            if !response.trim().is_empty() {
                now.quotes.push((reply.text.clone(), response));
            }
            now.files.extend(reply.attached.iter().cloned());
            now.names.extend(self.sent_names(&reply.attached));
        }
        // (One its box turned down, or whose answer was lost, is shown here alone too.)
        let here_only = |outgoing: &&Outgoing| !outgoing.taken && !outgoing.arrived && outgoing.at_box.is_none() && !outgoing.receipt_pending;
        let mut parts: Vec<Written> = self.starting.iter().cloned().collect();
        parts.extend(self.outgoing.iter().filter(here_only).map(|outgoing| Written { words: outgoing.words.clone(), files: outgoing.files.clone(), names: outgoing.names.clone(), ..Written::default() }));
        let (before, unchanged) = match (&self.editing, &self.browsing) {
            (Some(editing), _) => editing.before(&now.words),
            (None, Some(browsing)) => browsing.before(&now.words),
            (None, None) => (Written::default(), false),
        };
        parts.push(before);
        if !unchanged {
            parts.push(now);
        }
        Written::joined(parts)
    }

    fn write_again(&mut self, written: Written, cx: &mut Context<Self>) {
        let Written { words, pasted, files, names, quotes } = written;
        self.put_text(words, pasted.into_iter().map(|(from, to)| from..to).collect(), false, cx);
        // A drive can be away. Keep every reference in place until Send or removal.
        self.attach_as(files, names, cx);
        self.set_quotes(quotes.into_iter().map(|(text, response)| Quote { text, response }).collect(), cx);
        cx.notify();
    }

    /// Hold until the operation finishes, even if the view that began it is gone.
    pub(crate) fn keep_for_result(&self) -> Rc<()> {
        self.pending.clone()
    }

    /// Only a resting session editor can be rebuilt. An empty field alone doesn't
    /// rule out a file chooser, an edit, a queued send or an undelivered receipt.
    pub(crate) fn idle(&self, cx: &App) -> bool {
        !self.shown && self.note.is_none() && !self.field.read(cx).has_edits()
            && self.attached.is_empty() && self.quotes.is_empty() && self.reply.is_none()
            && self.editing.is_none() && self.next_edit.is_none() && self.browsing.is_none()
            && !self.sending && self.starting.is_none() && self.send_when_back.is_none()
            && self.on_its_way.is_none() && self.to_go.is_empty() && self.outgoing.is_empty()
            && self.restored_queue_receipts.is_empty() && self.files_coming.is_none()
            && self.picking.is_none() && !self.confirming_full_access
            && Rc::strong_count(&self.pending) == 1 && self.tasks.iter().all(Task::is_ready)
    }

    /// Whether something here would be gone with the app.
    fn loses(&self, window: &Window, cx: &App) -> bool {
        if self.whose().is_some() && crate::unsent::kept(cx) {
            return self.files_coming.is_some();
        }
        self.sending || !self.to_go.is_empty() || self.files_coming.is_some() || !self.quotes.is_empty() || self.reply.is_some() || self.editing.is_some() || self.holds_words(window, cx)
    }

    /// Whether words or files are here that aren't sent.
    fn holds_words(&self, window: &Window, cx: &App) -> bool {
        // (An item's description shows what's kept: it's being changed while it has the keyboard.)
        let shows_kept = self.item_editor && self.item_selector == "item-composer" && self.field.read(cx).named_in().is_none() && !self.field.focus_handle(cx).is_focused(window);
        !shows_kept && (!self.text(cx).trim().is_empty() || !self.attached.is_empty())
    }

    /// The shared composer attachment flow, with an item description instead of chat controls.
    pub fn item(client: BoxClient, cx: &mut Context<Self>) -> Composer {
        Self::make(client, Target::New(StartIn::Chat), None, false, Some((3, "Add description…")), cx)
    }

    /// The same, for a comment or a reply on an item's page: `lines` tall at first.
    pub fn item_comment(client: BoxClient, lines: usize, placeholder: &'static str, cx: &mut Context<Self>) -> Composer {
        let composer = Self::make(client, Target::New(StartIn::Chat), None, false, Some((lines, placeholder)), cx);
        composer.field.update(cx, |field, _| field.set_within(Some("your comment".into())));
        composer
    }

    fn make(client: BoxClient, target: Target, folder: Option<String>, read: bool, item: Option<(usize, &'static str)>, cx: &mut Context<Self>) -> Composer {
        let item_editor = item.is_some();
        let mut submits = !item_editor && crate::yours::now(cx).general.send_with == SendWith::Return;
        let item_selector = if item.is_some_and(|(_, words)| words != "Add description…") { "comment-composer" } else { "item-composer" };
        let placeholder: SharedString = match &target {
            Target::Session { .. } => "Ask anything".into(),
            Target::New(StartIn::Side(_)) => "Ask a side question…".into(),
            Target::New(_) => "What should we work on?".into(),
            Target::NewBot => "What should it do?".into(),
            Target::GroupChat { .. } => "Message the group…".into(),
        };
        let field = cx.new(|cx| {
            let field = TextField::new(cx).counted_by_owner().multi_line(item.map_or(1, |(lines, _)| lines), if item_editor { 12 } else { 10 }).bare().submits_on_enter(submits).placeholder(item.map_or_else(|| placeholder.clone(), |(_, words)| words.into()));
            // (What's pasted long is kept apart in what's sent: drawn monospaced, folded, in a
            // group chat's too, whose messages carry only words and what was pasted in them.)
            let field = if !item_editor { field.takes_files() } else { field };
            if item_editor { field.markdown() } else { field.marks_pastes(kuvo_box::parts::is_long_paste) }
        });
        let pasting = cx.subscribe(&field, |this: &mut Composer, _, pasted: &Pasted, cx| this.paste(pasted.clone(), cx));
        // A file's name is a chip in the words: one Backspace takes it, and the file with it.
        let names = Rc::new(std::cell::RefCell::new(names::Names::default()));
        let removing = cx.subscribe(&field, |this: &mut Composer, _, removed: &AtomsRemoved, cx| this.forget_named(&removed.0, cx));
        // ↑ on its first line, ↓ on its last: the messages sent before (`history`).
        let stepping = cx.subscribe(&field, |this: &mut Composer, _, edge: &PastEdge, cx| this.step_history(*edge, cx));
        if !item_editor {
            let find = names::name_atoms(names.clone());
            field.update(cx, |field, cx| field.set_atoms(find, cx));
        }
        let previews = tiles::previews(cx);
        let watching = cx.observe(&previews, |_, _, cx| cx.notify());
        let send_with = cx.observe_global::<crate::yours::Store>(move |this: &mut Composer, cx| {
            let now = !this.item_editor && crate::yours::now(cx).general.send_with == SendWith::Return;
            if now != submits {
                submits = now;
                this.field.update(cx, |field, _| field.set_submits_on_enter(submits));
                cx.notify();
            }
        });
        let subscription = cx.subscribe(&field, |this: &mut Composer, _, event: &TextFieldEvent, cx| {
            if this.item_editor {
                cx.notify();
                return;
            }
            match event {
                TextFieldEvent::Submit(_) if this.editing.is_some() => this.save_edit(cx),
                TextFieldEvent::Submit(_) => this.send(cx),
                TextFieldEvent::Cancel if this.editing.is_some() => this.cancel_edit(cx),
                TextFieldEvent::Cancel if this.browsing.is_some() => this.leave_history(cx),
                TextFieldEvent::Cancel => {
                    if this.running && this.text(cx).trim().is_empty() {
                        this.stop(cx);
                    }
                }
                TextFieldEvent::Changed => {
                    // (Written on, a send waiting for its files is let go: Return again sends.)
                    this.send_when_back = None;
                    this.list_at = 0;
                    this.read_mentions(cx);
                    this.edit_typed(cx);
                    // (A note said once goes as what's written changes; its computer not answering is
                    // its own line, said until it does, whatever's written.)
                    if this.note.is_some() && this.text(cx) != this.noted {
                        this.note = None;
                    }
                    cx.notify();
                }
            }
        });
        let (this, id) = (cx.weak_entity(), cx.entity_id());
        let composers = cx.default_global::<Composers>();
        composers.0.retain(|composer| composer.upgrade().is_some());
        composers.0.push(this);
        let mut composer = Composer {
            item_editor,
            item_selector,
            item_attaching: false,
            attachment_generation: 0,
            item_files_pending: 0,
            item_files_failed: None,
            item_keys: Vec::new(),
            item_key: 0,
            home: client.clone(),
            delivery_box: DeliveryBox::new(client.clone(), None),
            client,
            delivery_line: None,
            away_line: None,
            runs_on: Vec::new(),
            runs_on_now: 0.0,
            goes: None,
            on: None,
            runs_on_menu: PopoverMenuHandle::default(),
            target,
            new_on: None,
            field,
            field_held: false,
            running: false,
            turn: None,
            sending: false,
            starting: None,
            on_its_way: None,
            to_go: std::collections::VecDeque::new(),
            unanswered: false,
            has_queue: false,
            only_queues: false,
            model_menu: PopoverMenuHandle::default(),
            catalog: None,
            header_model: None,
            first_provider: None,
            last_model_name: None,
            model_unread: false,
            model_read_pending: false,
            models_wake: None,
            models_unwoken: false,
            _models_wake: None,
            deferred_context: None,
            outgoing: Vec::new(),
            taken_back: HashSet::new(),
            restored_queue_receipts: HashSet::new(),
            live: read,
            models: Models::default(),
            picked: None,
            folder,
            reads: 0,
            retry: RETRY_FIRST,
            retrying: None,
            unsaid: false,
            picking: None,
            place_known: false,
            place_failed: None,
            shown: true,
            suggested: Default::default(),
            list_scroll: ScrollHandle::new(),
            list_at: 0,
            list_dismissed: None,
            note: None,
            quiet: None,
            noted: String::new(),
            attached: Vec::new(),
            quotes: Vec::new(),
            reply: None,
            replies: 0,
            references: Vec::new(),
            names,
            wanted: Vec::new(),
            previews,
            docked: false,
            read_only: false,
            context: None,
            context_reads: 0,
            focus_field: false,
            mentions: Vec::new(),
            mentions_for: None,
            mention_reads: 0,
            mention_pending: false,
            named: Vec::new(),
            group_chat_members: Vec::new(),
            placeholder,
            approval: None,
            here: None,
            picked_approval: None,
            approval_picks: 0,
            confirming_full_access: false,
            full_access_over: false,
            worktree: false,
            computer: "this computer".into(),
            session_on: None,
            session_on_name: None,
            queue_needs: None,
            queue_resumes: None,
            sign_in_bar: None,
            before_another: None,
            wants_sign_ins: false,
            editing: None,
            next_edit: None,
            history: None,
            browsing: None,
            files_coming: None,
            send_when_back: None,
            pending: Rc::new(()),
            display_reads: Vec::new(),
            tasks: Vec::new(),
            _field: subscription,
            _pasting: pasting,
            _removing: removing,
            _stepping: stepping,
            _send_with: send_with,
            _previews: watching,
        };
        cx.observe_self(|this, cx| this.keep(cx)).detach();
        cx.subscribe_self(|this, event: &ComposerEvent, cx| {
            if *event == ComposerEvent::Outgoing {
                this.keep(cx);
            }
        })
        .detach();
        cx.on_release(move |_, cx| crate::unsent::let_go(id, cx)).detach();
        composer.take_kept(cx);
        // A group chat has no model of its own to pick: its bots each have theirs.
        if read && !matches!(composer.target, Target::GroupChat { .. }) {
            composer.read_models(cx);
            // (A conversation's mode is read as it's shown: `set_shown`.)
            if matches!(composer.target, Target::New(_)) {
                composer.read_approval(cx);
            }
        }
        composer
    }

    pub(crate) fn set_placeholder(&mut self, placeholder: SharedString, cx: &mut Context<Self>) {
        if self.placeholder != placeholder {
            self.placeholder = placeholder.clone();
            if !self.client.gate().is_held() {
                self.field.update(cx, |field, _| field.set_placeholder(placeholder));
            }
            cx.notify();
        }
    }

    pub(crate) fn set_group_chat_members(&mut self, members: Vec<Mention>, cx: &mut Context<Self>) {
        if self.group_chat_members != members {
            self.group_chat_members = members;
            self.read_mentions(cx);
            cx.notify();
        }
    }

    pub(crate) fn named_members(&self, cx: &App) -> Vec<&str> {
        let text = self.text(cx);
        self.named.iter().filter(|(token, _)| mentioned(&text, token)).map(|(_, id)| id.as_str()).collect()
    }

    pub(crate) fn clear_sent(&mut self, cx: &mut Context<Self>) {
        self.named.clear();
        self.set_quotes(Vec::new(), cx);
        self.clear_attachments(cx);
        self.field.update(cx, |field, cx| field.set_text("", cx));
    }

    pub fn field(&self) -> &Entity<TextField> {
        &self.field
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// What the chips show, as the box last said it.
    pub fn models(&self) -> &Models {
        &self.models
    }

    /// What the composer says now: a note said once (what couldn't go, stop or change), else its
    /// quiet line (its computer not answering, its messages waiting).
    pub fn note(&self) -> Option<&Note> {
        self.note.as_ref().or(self.quiet.as_ref())
    }

    pub(crate) fn text(&self, cx: &App) -> String {
        self.field.read(cx).text().to_owned()
    }

    /// What was pasted in it, where it is in `sent`, the words it's sent as.
    pub(crate) fn pasted_for(&self, sent: &str, cx: &App) -> Vec<kuvo_box::parts::Pasted> {
        let field = self.field.read(cx);
        let pasted: Vec<_> = field.pasted().into_iter().map(|part| kuvo_box::parts::Pasted { start: part.start, end: part.end }).collect();
        kuvo_box::parts::pasted_for(field.text(), sent, &pasted)
    }

    /// Where a new conversation starts (the landing view's project chip).
    pub fn set_start(&mut self, place: StartIn, cx: &mut Context<Self>) {
        // (Its models are read again by what moved it: opening the landing view, or a pick.)
        if let Target::New(was) = &self.target
            && *was != place
        {
            self.target = Target::New(place);
            cx.notify();
        }
    }

    /// The conversation's folder, where what's offered is read (none known yet).
    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    /// The conversation's folder, as its box lists it: what's offered is read there, its project's
    /// own models too (`models.offered.folder`). Whether it was read again for it (a folder it
    /// didn't have, in the app).
    pub fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) -> bool {
        if self.folder == folder {
            return false;
        }
        self.folder = folder;
        cx.notify();
        if self.live {
            self.read_models(cx);
        }
        self.live
    }

    /// The folder what's offered is read in: a conversation's, or the project a new one starts in.
    fn offered_in(&self) -> Option<String> {
        match &self.target {
            Target::Session { .. } => self.folder.clone(),
            // (The box reads its own lists for one that isn't a folder there.)
            Target::New(StartIn::Project(project)) => Some(there(project).to_owned()),
            Target::New(_) | Target::NewBot | Target::GroupChat { .. } => None,
        }
    }

    // MARK: Runs on

    /// Runs on, as the nearest box says it, `now` (for when an away one was last seen). The one
    /// picked going away, or no longer listed: this computer, again.
    pub fn set_runs_on(&mut self, computers: Vec<RunsOnComputer>, now: f64, cx: &mut Context<Self>) {
        self.runs_on_now = now;
        if self.runs_on == computers {
            return;
        }
        self.runs_on = computers;
        // (A bot is made where it was asked for: Return again never makes it on this one instead.)
        if let Some(on) = self.on.clone()
            && self.target != Target::NewBot
            && !self.runs_on.iter().any(|row| row.computer.id == on && !row.away && !row.here)
        {
            self.pick_computer(None, cx);
        }
        cx.notify();
    }

    /// The computer picked in Runs on, by its key (none: this one).
    pub fn runs_on(&self) -> Option<&str> {
        self.on.as_deref()
    }

    /// (A side chat runs where its conversation is.)
    fn picks_computer(&self) -> bool {
        matches!(self.target, Target::New(StartIn::Project(_) | StartIn::Placed(_) | StartIn::Chat) | Target::NewBot)
    }

    /// Picks where a new conversation runs: another computer by its key, or this one (none).
    /// What it starts on is that computer's to offer, so what was picked for the last is let go.
    pub fn pick_computer(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if !self.picks_computer() || self.on == key {
            return;
        }
        // (Only one Runs on lists and doesn't say is away: this window's own box otherwise. One it
        // doesn't reach yet, a rented one asleep on standby say, by its key: what it offers is read
        // there once it's reached, as its box wakes it for the projects it's asked for there.)
        let client = match &key {
            Some(key) => match self.runs_on.iter().find(|row| row.computer.id == *key && !row.away && !row.here) {
                Some(row) => self.home.peer(key).unwrap_or_else(|| self.home.peer_for_owner(key, &row.computer.name)),
                None => return,
            },
            None => self.home.clone(),
        };
        self.client = client;
        self.on = key.clone();
        self.mentions_for = None;
        self.read_mentions(cx);
        self.picked = None;
        self.picked_approval = None;
        self.confirming_full_access = false;
        self.approval = None;
        self.here = None;
        self.catalog = None;
        self.models = Models::default();
        (self.models_wake, self._models_wake) = (None, None);
        self.computer = self.runs_on_name(key.as_deref()).into();
        cx.emit(ComposerEvent::RunsOn(key));
        cx.notify();
    }

    /// A computer's name as Runs on says it: "This Mac" for this window's own.
    pub(crate) fn runs_on_name(&self, key: Option<&str>) -> String {
        let row = match key {
            Some(key) => self.runs_on.iter().find(|row| row.computer.id == key),
            None => self.runs_on.iter().find(|row| row.here),
        };
        match row {
            Some(row) if !row.here => row.computer.name.clone(),
            Some(row) if !self.home.here() => row.computer.name.clone(),
            // (The one picked, left out of the list since.)
            None if key.is_some() && key == self.on.as_deref() => self.computer.to_string(),
            _ => crate::launch::HERE.to_owned(),
        }
    }

    /// What makes Runs on's menu: your computers as listed now, an away one with when it was seen.
    fn runs_on_menu(&self, cx: &mut Context<Self>) -> impl Fn(&mut App) -> Entity<Menu> + 'static {
        let rows: Vec<(Option<String>, String, Option<String>, bool)> = self
            .runs_on
            .iter()
            .map(|row| {
                let key = (!row.here).then(|| row.computer.id.clone());
                let name = self.runs_on_name(key.as_deref());
                let said = row.away.then(|| if row.updating { "Updating…".to_owned() } else { row.last_seen.map(|seen| format!("seen {}", crate::time::relative(seen, self.runs_on_now, crate::time::Direction::Past).short)).unwrap_or_else(|| "Away".into()) });
                (key, name, said, row.away)
            })
            .collect();
        let (this, picked, home) = (cx.entity().downgrade(), self.on.clone(), self.home.clone());
        move |cx| {
            let (rows, this, picked, home) = (rows.clone(), this.clone(), picked.clone(), home.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(240.)).header("Runs on");
                for (key, name, said, away) in rows {
                    let this = this.clone();
                    let checked = key == picked;
                    let mut entry = MenuEntry::new(name).icon(crate::computers::icon_of(&home, key.as_deref())).checked(checked).disabled(away);
                    if let Some(said) = said {
                        entry = entry.detail(said);
                    }
                    menu = menu.entry(entry.on_select(move |_, cx| {
                        this.update(cx, |this, cx| this.pick_computer(key.clone(), cx)).ok();
                    }));
                }
                menu
            })
        }
    }

    /// Opens Runs on's menu (for the shots, which press nothing).
    pub fn open_runs_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = match self.session_runs_on_menu() {
            Some(build) => build(window, cx),
            None => self.runs_on_menu(cx)(cx),
        };
        self.runs_on_menu.open(menu, window, cx);
    }

    pub(crate) fn set_goes(&mut self, goes: Option<Goes>, cx: &mut Context<Self>) {
        let same = match (&self.goes, &goes) {
            (Some(was), Some(now)) => was.source == now.source && was.project == now.project,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.goes = goes;
            cx.notify();
        }
    }

    /// The computer a conversation is on, as Runs on says it.
    fn session_runs_on(&self) -> String {
        match (self.session_on.as_deref(), &self.session_on_name) {
            (Some(key), _) if self.runs_on.iter().any(|row| row.computer.id == key) => self.runs_on_name(Some(key)),
            (Some(_), Some(name)) => name.clone(),
            _ => self.runs_on_name(None),
        }
    }

    /// The icon beside a computer's name in Runs on, by its key (none: this one's).
    pub fn computer_icon(&self, key: Option<&str>) -> IconName {
        crate::computers::icon_of(&self.home, key)
    }

    /// Where the session in this conversation can go: Runs on's menu under it (none in a new one).
    fn session_runs_on_menu(&self) -> Option<impl Fn(&mut Window, &mut App) -> Entity<Menu> + 'static> {
        let Target::Session { id, .. } = &self.target else { return None };
        let goes = self.goes.clone()?;
        let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, id.clone());
        let computer = self.session_runs_on();
        // (Whether this window's own box is this computer's is the moves' to say: in a session that's
        // away, `home` is the box it's on.)
        let here = self.runs_on.iter().find(|row| row.here).map(|row| row.computer.id.clone());
        Some(move |window: &mut Window, cx: &mut App| {
            crate::moves::MovesView::runs_on_menu(&goes.moves, target.clone(), goes.source.clone(), computer.clone(), here.clone(), window, cx)
        })
    }

    /// The same control in a conversation: where it runs, and where else it can go. Its computer
    /// can't take a project's files along yet: it only says where it runs.
    fn session_runs_on_chip(&self) -> Option<AnyElement> {
        let goes = self.goes.clone()?;
        if self.runs_on.len() < 2 && self.session_on.is_none() {
            return None;
        }
        let computer = self.session_runs_on();
        let chip = Button::new("runs-on-chip", computer.clone()).ghost().size(ButtonSize::Small).icon(self.computer_icon(self.session_on.as_deref()));
        let selected = div().debug_selector(|| "runs-on-chip".into());
        if goes.project && !self.client.advertises(kuvo_box::moves::PROJECTS) {
            return Some(selected.child(chip.said().tooltip(format!("Runs on {computer}"))).into_any_element());
        }
        let trigger = selected.child(chip.disabled(self.client.gate().is_held()).tooltip("Runs on: the computer the session works on"));
        let build = self.session_runs_on_menu()?;
        Some(
            PopoverMenu::new("runs-on-menu", trigger, build)
            .with_handle(self.runs_on_menu.clone())
            .above()
            .centered()
            .into_any_element(),
        )
    }

    /// "This Mac ⌄": where a new conversation runs, beside its model, and the menu of your
    /// computers; one that's away says when it was seen, and can't be picked. None with only one.
    fn runs_on_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.picks_computer() || self.item_editor || self.runs_on.len() < 2 {
            return None;
        }
        let label = self.runs_on_name(self.on.as_deref());
        let trigger = div().debug_selector(|| "runs-on-chip".into()).child(
            Button::new("runs-on-chip", label)
                .disabled(self.home.gate().is_held() || self.sending)
                .ghost()
                .size(ButtonSize::Small)
                .icon(self.computer_icon(self.on.as_deref()))
                .tooltip(if self.target == Target::NewBot { "Runs on: the computer the bot works on" } else { "Runs on: the computer the session works on" }),
        );
        let build = self.runs_on_menu(cx);
        Some(
            PopoverMenu::new("runs-on-menu", trigger, move |_, cx| build(cx))
            .with_handle(self.runs_on_menu.clone())
            .above()
            .centered()
            .into_any_element(),
        )
    }

    /// The run under way, as its box names it.
    pub fn set_turn(&mut self, turn: Option<String>) {
        self.turn = turn;
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.running != running {
            self.running = running;
            // (A run's end: how full its context is now, for the ring.)
            if !running && self.shown && self.live {
                self.read_context(cx);
            }
            cx.notify();
        }
    }

    /// Whether anything waits in the conversation's queue, as its box says.
    pub fn set_has_queue(&mut self, has_queue: bool, cx: &mut Context<Self>) {
        if self.has_queue != has_queue {
            self.has_queue = has_queue;
            cx.notify();
        }
    }

    /// Whether the agent takes nothing while it works, so Send queues for after the run.
    pub fn set_only_queues(&mut self, only_queues: bool, cx: &mut Context<Self>) {
        if self.only_queues != only_queues {
            self.only_queues = only_queues;
            cx.notify();
        }
    }

    /// Whether a queued message has a run or another message to wait for.
    pub fn can_queue(&self) -> bool {
        matches!(self.target, Target::Session { .. }) && (self.running || self.has_queue)
    }

    /// The model the chip names: the conversation's as its box says, else the one picked here.
    pub fn model(&self) -> Option<ModelRef> {
        match &self.target {
            Target::Session { .. } => self.models.state.as_ref().map_or_else(|| self.header_model.clone(), |state| state.model.clone()),
            // (With nothing that runs there: what it starts on once it's signed in to.)
            Target::New(_) | Target::NewBot => self.picked.clone().or_else(|| {
                let offered = self.models.offered.as_ref()?;
                offered.starting.clone().flatten().or_else(|| offered.starts_on.as_ref().map(|starts| starts.model.clone()))
            }),
            Target::GroupChat { .. } => None,
        }
    }

    /// The first mark is a display hint only. The picker and delivery use the session's own state.
    pub(crate) fn working_provider(&self) -> Option<String> {
        if self.models.state.is_none() && self.header_model.is_none() {
            return self.first_provider.clone();
        }
        self.model().map(|model| model.provider_id)
    }

    /// What the box offers: for a conversation, its own side's models (it's put on one of those in
    /// place); for a new one, all of them. Those a picker leaves out (retiring, hidden) aren't here.
    pub fn menu_models(&self) -> Vec<OfferedModel> {
        let side = match &self.target {
            Target::Session { place, .. } => Some(Side::of(*place)),
            Target::New(_) | Target::NewBot | Target::GroupChat { .. } => None,
        };
        self.models.offered.iter().flat_map(Offered::pickable).filter(|model| model.is_offered() && (self.models.offered.as_ref().is_some_and(|offered| offered.scoped) || side.is_none_or(|side| model.side == side))).cloned().collect()
    }

    pub(crate) fn folder_on_screen(&self) -> Option<&str> {
        self.folder().filter(|folder| self.shown && !folder.is_empty())
    }

    /// Whether it's on screen. A kept conversation's composer isn't asked again in the background;
    /// shown again, what the box couldn't say is asked for at once.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        if let Some(picker) = self.model_menu.view().and_then(|view| view.downcast::<ModelPicker>().ok()) {
            picker.update(cx, |picker, cx| picker.composer_shown(shown, cx));
        }
        cx.notify();
        if !shown {
            self.retrying = None;
            self.leave_suggestion(cx);
        } else {
            if self.unsaid && self.live {
                self.read_models(cx);
            }
            // (Its mode may have changed elsewhere meanwhile: on the phone, or by its bot.)
            if self.live && matches!(self.target, Target::Session { .. }) {
                self.read_approval(cx);
                self.read_context(cx);
            }
        }
    }

    /// What the model chip says: the model's name, "Choose a Model", or (its model not said yet, or
    /// not read) "Model", so one can still be picked; a new conversation waits for its box.
    pub fn chip_label(&self) -> Option<String> {
        if matches!(self.target, Target::GroupChat { .. }) { return None; }
        let model = self.model();
        if self.models.offered.is_none() && model.is_none() && !matches!(self.target, Target::Session { .. }) {
            // (Of one that sleeps, never read here: opening it asks.)
            return self.client.asleep().then(|| "Model".to_owned());
        }
        if self.needs_model() {
            let action = self.models.state.as_ref().and_then(|state| state.action.as_ref()).filter(|action| action.kind == "choose");
            let choice = self.models.offered.as_ref().and_then(|offered| offered.start_choice.as_ref());
            return Some(action.map(|action| action.label.clone()).or_else(|| choice.map(|choice| choice.label.clone())).unwrap_or_else(|| "Choose a Model".to_owned()));
        }
        Some(self.reported_model_name().or_else(|| model.map(|model| model.id)).unwrap_or_else(|| "Model".to_owned()))
    }

    fn reported_model_name(&self) -> Option<String> {
        let named = self.models.state.as_ref().and_then(|state| state.name.clone());
        let model = self.model();
        let listed = model.as_ref().and_then(|model| self.menu_models().into_iter().find(|offered| offered.is(model))).map(|offered| offered.name);
        named.or(listed).or_else(|| {
            let model = model.as_ref()?;
            let (last, name) = self.last_model_name.as_ref()?;
            (last.provider_id == model.provider_id && last.id == model.id).then(|| name.clone())
        })
    }

    /// Whether the box offers models of another side than the conversation's, which it can't be
    /// put on in place.
    pub fn left_out(&self) -> bool {
        if self.models.offered.as_ref().is_some_and(|offered| offered.scoped) { return false; }
        let Target::Session { place, .. } = &self.target else { return false };
        let models = self.models.offered.as_ref().map(|offered| offered.models.as_slice()).unwrap_or_default();
        models.iter().any(|model| model.is_offered() && model.side != Side::of(*place))
    }

    /// The model's efforts, as the box offers it.
    pub fn efforts(&self) -> Vec<String> {
        let Some(model) = self.model() else { return Vec::new() };
        self.models.offered.iter().flat_map(Offered::pickable).find(|offered| offered.is(&model)).map(|offered| offered.efforts.clone()).unwrap_or_default()
    }

    /// Whether Send waits for a model to be chosen: the conversation's is gone or there's none, or
    /// (a new one) the box says nothing runs and none's picked.
    pub fn needs_model(&self) -> bool {
        match &self.target {
            Target::Session { .. } => self.models.state.as_ref().is_some_and(|state| state.choose),
            // (With no agent used anywhere it starts too: what's sent waits for the first.)
            Target::New(_) | Target::NewBot => self.model().is_none() && self.models.offered.as_ref().is_some_and(|offered| offered.starting == Some(None) && !offered.nobody),
            Target::GroupChat { .. } => false,
        }
    }

    /// Takes what the box says of the models, as a read brings it (tests and shots hand it in).
    pub fn take_models(&mut self, models: Models, cx: &mut Context<Self>) {
        self.models = models;
        self.header_model = None;
        self.last_model_name = None;
        self.model_unread = false;
        self.remember_model_name();
        self.catalog = None;
        cx.notify();
    }

    fn remember_model_name(&mut self) {
        if matches!(self.target, Target::Session { .. })
            && let (Some(model), Some(name)) = (self.model(), self.reported_model_name())
        {
            self.last_model_name = Some((model, name));
        }
    }

    /// Runs `work` off the UI thread, then `then` with what it gave.
    fn spawn<T: Send + 'static>(&mut self, cx: &mut Context<Self>, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Composer, T, &mut Context<Self>) + 'static) {
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(Self::run(cx, work, then));
    }

    fn display_read<T: Send + 'static>(&mut self, cx: &mut Context<Self>, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Composer, T, &mut Context<Self>) + 'static) {
        self.display_reads.retain(|task| !task.is_ready());
        self.display_reads.push(Self::run(cx, work, then));
    }

    fn run<T: Send + 'static>(cx: &mut Context<Self>, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Composer, T, &mut Context<Self>) + 'static) -> Task<()> {
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| then(this, result, cx)).ok();
        })
    }

    /// Reads the conversation's model and the confirmed list its box offers.
    pub fn read_models(&mut self, cx: &mut Context<Self>) {
        self.read_models_with(false, cx);
    }

    fn read_models_with(&mut self, refresh: bool, cx: &mut Context<Self>) {
        self.reads += 1;
        // (Once each time the picker opens.)
        self.wants_sign_ins |= refresh;
        let sign_ins = self.wants_sign_ins;
        self.model_read_pending = true;
        let read = self.reads;
        let (client, target, picked, folder) = (self.client.clone(), self.target.clone(), self.picked.clone(), self.offered_in());
        self.display_read(cx, move || models_of(&client, &target, picked.as_ref(), folder.as_deref(), refresh, sign_ins), move |this, (offered, said_all, state), cx| {
            if this.reads == read {
                this.took_models(offered, said_all, state, cx);
            }
        });
    }

    /// A read replaces the selectable catalog; absent readiness keeps the display facts.
    fn took_models(&mut self, mut offered: Option<Offered>, said_all: bool, state: Option<Said>, cx: &mut Context<Self>) {
        self.model_read_pending = false;
        if let Some(offered) = &mut offered {
            self.wants_sign_ins &= !offered.with_sign_ins;
            if self.model_menu.is_open() && let Some(before) = &self.models.offered {
                // (One whose sign-in ended while it's open is among those to sign in to now: read
                // with them, once, so that it never goes from the list.)
                if before.with_sign_ins && !offered.with_sign_ins && offered.lost_one_of(before) {
                    self.wants_sign_ins = true;
                    return self.read_what_runs(cx);
                }
                offered.keep_sign_ins_of(before);
            }
            let choose = match &state { Some(Said::Is(state)) => state.choose, _ => false };
            self.wants_sign_ins |= lacks_a_start(&self.target, self.picked.as_ref(), offered, choose);
        }
        if offered.is_some() {
            self.models_wake = None;
        }
        let mut said_all = said_all;
        // The box alone confirms the list, including an incomplete answer.
        self.remember_model_name();
        let before_model = self.model();
        let was_unread = self.model_unread;
        let catalog_changed = self.models.offered != offered;
        if catalog_changed {
            self.catalog = None;
            self.models.offered = offered;
            self.follow_another_plan();
        }
        match state {
            // While a pick is on its way, what's said of another model is of the one before.
            Some(Said::Is(state)) if self.picking.as_ref().is_some_and(|picking| state.model.as_ref() != Some(picking)) => {}
            Some(Said::Is(state)) => {
                self.models.state = Some(*state);
                self.header_model = None;
                self.model_unread = false;
            }
            // Left out (the box can't say yet), or not read: its model and name stay, with no
            // refusal of its own (PROTOCOL.md, "A session's model"), and it's asked again.
            Some(Said::Unsaid(header)) => {
                self.model_unread = true;
                // The header is a fallback when we haven't been told the actual model. It may
                // be older than the last model state, whose selection and name we keep.
                if let Some(header) = header
                    && self.picking.is_none() && !self.model_fixed()
                    && self.models.state.as_ref().and_then(|state| state.model.as_ref()).is_none()
                    && before_model.as_ref() != Some(&header)
                {
                    self.models.state = None;
                    self.header_model = Some(header);
                }
                if let Some(state) = self.models.state.as_mut() {
                    // Clear unconfirmed readiness, not the last reported display level.
                    let effort = state.effective_effort.take();
                    state.unsaid();
                    state.effective_effort = effort;
                }
                said_all = false;
            }
            None => {}
        }
        // A side that couldn't say (or a read that failed): asked again in a while, longer each
        // time, while it's on screen.
        self.remember_model_name();
        let recovered = self.unsaid && said_all || was_unread && !self.model_unread;
        self.unsaid = !said_all;
        if let Some(context) = self.deferred_context.take() {
            self.take_context_read(Ok(context), cx);
        }
        if recovered && self.live && self.shown && matches!(self.target, Target::Session { .. }) {
            self.read_approval(cx);
            self.read_context(cx);
        }
        if said_all {
            self.retry = RETRY_FIRST;
            self.retrying = None;
        } else if self.live && self.shown {
            let wait = self.retry;
            self.retry = (self.retry * 2).min(RETRY_MOST);
            self.retrying = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| this.read_models(cx)).ok();
            }));
        }
        if catalog_changed || before_model != self.model() {
            self.update_open_picker(cx);
        }
        cx.notify();
    }

    /// What its box says of the conversation's model, handed in as a read would bring it (tests).
    #[cfg(feature = "stand-in")]
    pub fn take_state(&mut self, state: ModelState, cx: &mut Context<Self>) {
        self.took_models(self.models.offered.clone(), true, Some(Said::Is(Box::new(state))), cx);
    }

    /// Reads what the chips show at once, on this thread (shots and tests, against a stand-in).
    #[cfg(feature = "stand-in")]
    pub fn read_at_once(&mut self, cx: &mut Context<Self>) {
        let (offered, said_all, state) = models_of(&self.client, &self.target, self.picked.as_ref(), self.offered_in().as_deref(), false, self.wants_sign_ins);
        self.took_models(offered, said_all, state, cx);
        match &self.target {
            Target::Session { id, place } => {
                if let Ok(approval) = self.client.session_approval(id) {
                    self.approval = Some(approval);
                }
                let context = self.client.session_context(id, *place);
                self.take_context_read(context, cx);
            }
            Target::New(_) => self.here = self.client.approval_here().ok(),
            Target::NewBot | Target::GroupChat { .. } => {}
        }
    }

    /// Where the conversation lives on its box, once its follow has found it.
    pub fn set_place(&mut self, place: Where, cx: &mut Context<Self>) {
        if !self.place_known {
            self.place_known = true;
            self.place_failed = None;
            // (A picker opened before it was known lists the models now.)
            self.tell_picker(cx);
            cx.notify();
        }
        if let Target::Session { place: was, .. } = &mut self.target
            && *was != place
        {
            *was = place;
            // (Its picker offers that side's models, one open now too.)
            self.catalog = None;
            self.update_open_picker(cx);
            self.read_models(cx);
            if self.live {
                self.read_context(cx);
            }
        }
    }

    /// Why where the conversation runs couldn't be found yet (`None`: it could, or it's still
    /// asked), in its box's words, as its follow says.
    pub fn set_place_failed(&mut self, words: Option<String>, cx: &mut Context<Self>) {
        if self.place_known || self.place_failed == words {
            return;
        }
        self.place_failed = words;
        self.tell_picker(cx);
    }

    /// Whether its model can be changed here now: a new one's always; a conversation's once it's
    /// known where it runs.
    pub fn can_pick(&self) -> bool {
        matches!(self.target, Target::New(_) | Target::NewBot) || self.place_known
    }

    /// What the picker says instead of its list: a conversation's computer not answering, in the
    /// words its line says it in; why where it runs couldn't be found, in its box's words; else,
    /// while that's asked, that it's being found.
    pub fn picker_notice(&self) -> Option<SharedString> {
        if matches!(self.target, Target::Session { .. })
            && let Some(away) = self.away_line.as_ref().or(self.place_failed.as_ref().filter(|_| !self.place_known))
        {
            return Some(away.clone().into());
        }
        (!self.can_pick()).then(|| "Finding where this conversation runs…".into()).or_else(|| self.models_wake.clone())
    }

    /// The picker opened on a computer that sleeps, whose models were never read here: it's woken
    /// for them, once. Where that failed, Try Again there or opening it again wakes it again.
    fn wake_for_models(&mut self, cx: &mut Context<Self>) {
        let Some(waking) = crate::waking::words(&self.client).filter(|_| self.models.offered.is_none()) else { return };
        self.models_wake = Some(waking.into());
        self.models_unwoken = false;
        let client = self.client.clone();
        self._models_wake = Some(cx.spawn(async move |this, cx| {
            let woken = client.wake().await;
            this.update(cx, |this, cx| {
                // (Another computer was picked meanwhile.)
                if !this.client.same_connection(&client) {
                    return;
                }
                match woken {
                    // (What it says stays until its models are here.)
                    Ok(()) => this.read_models_with(true, cx),
                    Err(error) => {
                        this.models_wake = Some(kuvo_box::accounts::said(&error).into());
                        this.models_unwoken = true;
                        this.tell_picker(cx);
                    }
                }
            })
            .ok();
        }));
    }

    /// What the open picker says instead of its list (tests): none where it lists the models, or
    /// isn't open.
    pub fn open_picker_notice(&self, cx: &App) -> Option<String> {
        let picker = self.model_menu.view()?.downcast::<ModelPicker>().ok()?;
        picker.read(cx).notice_shown().map(|notice| notice.to_string())
    }

    /// Why the conversation's model can't run here, as the open picker says it over its list
    /// (tests).
    pub fn open_picker_unavailable(&self, cx: &App) -> Option<String> {
        let picker = self.model_menu.view()?.downcast::<ModelPicker>().ok()?;
        picker.read(cx).unavailable_shown().map(|why| why.to_string())
    }

    /// The picker, while it's open (tests and shots).
    pub fn open_picker(&self) -> Option<Entity<ModelPicker>> {
        self.model_menu.view().and_then(|view| view.downcast::<ModelPicker>().ok())
    }

    /// The models the open picker lists now, by their ids (tests).
    pub fn open_picker_models(&self, cx: &App) -> Vec<String> {
        self.model_menu.view().and_then(|view| view.downcast::<ModelPicker>().ok()).map(|picker| picker.read(cx).models_listed()).unwrap_or_default()
    }

    /// The state code the open picker says in the shown agent's section, where its models are
    /// only its usual aliases yet (tests).
    pub fn open_picker_catalog_state(&self, cx: &App) -> Option<String> {
        self.model_menu.view().and_then(|view| view.downcast::<ModelPicker>().ok()).and_then(|picker| picker.read(cx).catalog_state_shown().map(str::to_owned))
    }

    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// What the picker says under its list: the box's note, else (a box before conversation-scoped
    /// offerings) that other sides' models need a new session.
    fn picker_note(&self) -> Option<SharedString> {
        self.models.offered.as_ref().and_then(|offered| offered.note.clone()).map(Into::into).or_else(|| self.left_out().then(|| "This conversation can use models from its own engine or coding agent. Start a new session to use other providers.".into()))
    }

    /// The picker, while it's open, told what it says instead of its list now.
    fn tell_picker(&self, cx: &mut Context<Self>) {
        let Some(picker) = self.model_menu.view().and_then(|view| view.downcast::<ModelPicker>().ok()) else { return };
        let notice = self.picker_notice();
        let retry = (self.models_unwoken && notice.is_some() && notice == self.models_wake).then(|| {
            let this = cx.entity().downgrade();
            Rc::new(move |_: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    this.wake_for_models(cx);
                    this.tell_picker(cx);
                })
                .ok();
            }) as crate::model_picker::OnAction
        });
        picker.update(cx, |picker, cx| {
            picker.set_notice(notice, cx);
            picker.set_notice_retry(retry, cx);
        });
    }

    /// The open picker draws the same confirmed catalog as its composer.
    fn update_open_picker(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.model_menu.view().and_then(|view| view.downcast::<ModelPicker>().ok()) else { return };
        let side = match &self.target {
            Target::Session { place, .. } => Some(Side::of(*place)),
            _ => None,
        };
        let (catalog, note) = ((*self.catalog()).clone(), self.picker_note());
        let states = self.models.offered.as_ref().map(Offered::catalog_states).unwrap_or_default();
        let current = self.model();
        picker.update(cx, |picker, cx| {
            picker.set_catalog_states(states, cx);
            picker.set_side(side, catalog, current, note, cx);
        });
        self.tell_picker(cx);
    }

    /// Picks a model (and effort) for the conversation, or for the new one.
    pub fn pick(&mut self, model: ModelRef, cx: &mut Context<Self>) {
        match self.target.clone() {
            // (Each of a group chat's bots has its own model.)
            Target::GroupChat { .. } => {}
            Target::New(_) | Target::NewBot => {
                self.picked = Some(model);
                self.read_models(cx);
            }
            Target::Session { id, place } => {
                // A read already on its way says what was before: it's left, and so is what's said
                // of another model until the change comes back.
                self.reads += 1;
                self.model_read_pending = false;
                self.deferred_context = None;
                // (One at a time, so the last one picked is the last its box hears of.)
                let on_its_way = self.picking.replace(model.clone()).is_some();
                // Shown at once; what its box says of it comes with the next read.
                // As without the box's word on it, until it's asked again.
                let name = self.menu_models().into_iter().find(|offered| offered.is(&model)).map(|offered| offered.name);
                if let Some(state) = self.models.state.as_mut() {
                    state.model = Some(model.clone());
                    state.name = name.or(state.name.take());
                    state.unsaid();
                }
                cx.notify();
                if !on_its_way {
                    self.send_pick(id, place, model, cx);
                }
            }
        }
    }

    /// Puts the conversation on `picked`, then on the latest one picked meanwhile.
    fn send_pick(&mut self, id: String, place: Where, picked: ModelRef, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let (session, model) = (id.clone(), picked.clone());
        self.spawn(cx, move || client.select_model(&session, place, &model), move |this, result, cx| {
            if let Some(latest) = this.picking.clone().filter(|latest| *latest != picked) {
                return this.send_pick(id, place, latest, cx);
            }
            this.picking = None;
            if let Err(error) = result {
                this.set_note(Note { text: format!("The model wasn’t changed: {error}").into(), warning: true }, cx);
            }
            this.read_models(cx);
        });
    }

    /// The computer it's on, by name, for the Full Access question ("This Mac", a machine's name).
    pub fn set_computer(&mut self, name: SharedString, cx: &mut Context<Self>) {
        if self.computer != name {
            self.computer = name;
            cx.notify();
        }
    }

    /// Whether its box couldn't say all it offers when last read (it's asked again in a while).
    pub fn models_unsaid(&self) -> bool {
        self.unsaid
    }

    /// Whether it reads the box by itself (the app), rather than showing what it's handed.
    pub fn reads(&self) -> bool {
        self.live
    }

    /// Reads the mode: the conversation's, or for a new one, this computer's.
    pub fn read_approval(&mut self, cx: &mut Context<Self>) {
        match self.target.clone() {
            Target::NewBot | Target::GroupChat { .. } => {}
            Target::Session { id, .. } => {
                let (client, picks) = (self.client.clone(), self.approval_picks);
                self.display_read(cx, move || client.session_approval(&id), move |this, read, cx| {
                    // (A pick since says newer than this read.)
                    if let (Ok(shown), true) = (read, this.approval_picks == picks) {
                        this.approval = Some(shown);
                        cx.notify();
                    }
                });
            }
            Target::New(_) => {
                let client = self.client.clone();
                self.display_read(cx, move || client.approval_here(), |this, read, cx| {
                    if let Ok(here) = read {
                        this.here = Some(here);
                        cx.notify();
                    }
                });
            }
        }
    }

    /// The mode as the menu shows it: the conversation's as its box says, or the one a new
    /// conversation will start with.
    pub fn approval(&self) -> Option<Shown> {
        match &self.target {
            Target::Session { .. } => self.approval.clone(),
            Target::New(_) => self.here.as_ref().map(|here| here.shown(self.picked_approval.clone().unwrap_or_else(|| here.default.clone()))),
            Target::NewBot | Target::GroupChat { .. } => None,
        }
    }

    /// Picks the mode: set on the box at once for a conversation (its box's answer shows), kept for
    /// a new one until it starts. Full Access not confirmed on this computer yet asks first.
    pub fn pick_approval(&mut self, approval: Approval, cx: &mut Context<Self>) {
        let Some(shown) = self.approval() else { return };
        match shown.choice(&approval).and_then(|choice| choice.unavailable.as_ref()).map(|why| why.reason.as_str()) {
            None => {}
            Some("fullAccessOff") => {
                self.confirming_full_access = true;
                cx.notify();
                return;
            }
            // Not to be had here, as its box says: shown, not picked.
            Some(_) => return,
        }
        self.confirming_full_access = false;
        match self.target.clone() {
            Target::NewBot | Target::GroupChat { .. } => {}
            Target::New(_) => {
                self.picked_approval = Some(approval);
                cx.notify();
            }
            Target::Session { id, .. } => {
                self.approval_picks += 1;
                let pick = self.approval_picks;
                let before = self.approval.clone();
                if let Some(shown) = self.approval.as_mut() {
                    shown.approval = approval.clone();
                }
                cx.notify();
                let client = self.client.clone();
                self.spawn(cx, move || client.set_session_approval(&id, &approval), move |this, result, cx| {
                    if this.approval_picks != pick {
                        return;
                    }
                    match result {
                        Ok(Picked::Set(shown)) => this.approval = Some(shown),
                        Ok(Picked::ConfirmFirst) => {
                            this.approval = before;
                            this.confirming_full_access = true;
                        }
                        Err(error) => {
                            this.approval = before;
                            this.set_note(Note { text: format!("The mode wasn’t changed: {}", kuvo_box::accounts::said(&error)).into(), warning: true }, cx);
                        }
                    }
                    cx.notify();
                });
            }
        }
    }

    /// You confirmed Full Access on this computer: it's switched on there, then picked.
    pub fn confirm_full_access(&mut self, cx: &mut Context<Self>) {
        self.confirming_full_access = false;
        cx.notify();
        let client = self.client.clone();
        self.spawn(cx, move || client.allow_full_access(), |this, result, cx| {
            match result {
                Ok(()) => {
                    if let Some(here) = this.here.as_mut() {
                        here.full_access = true;
                    }
                    if let Some(choice) = this.approval.as_mut().and_then(|shown| shown.options.iter_mut().find(|choice| choice.approval == Approval::FullAccess)) {
                        choice.unavailable = None;
                    }
                    this.pick_approval(Approval::FullAccess, cx);
                }
                Err(error) => this.set_note(Note { text: format!("Full Access wasn’t switched on: {}", kuvo_box::accounts::said(&error)).into(), warning: true }, cx),
            }
            cx.notify();
        });
    }

    /// Full Access left as it was.
    pub fn cancel_full_access(&mut self, cx: &mut Context<Self>) {
        self.confirming_full_access = false;
        cx.notify();
    }

    /// Whether a new conversation in a project starts in a worktree of its own (Local: no).
    pub fn set_worktree(&mut self, worktree: bool, cx: &mut Context<Self>) {
        if self.worktree != worktree {
            self.worktree = worktree;
            cx.notify();
        }
    }

    /// Whether Local or Worktree is offered: a new conversation in a project.
    pub fn offers_worktree(&self) -> bool {
        matches!(self.target, Target::New(StartIn::Project(_)))
    }

    /// Whether what's sent starts in a worktree of its own.
    pub fn starts_in_worktree(&self) -> bool {
        self.worktree && self.offers_worktree()
    }

    /// Sends what's written (or, in a new conversation, starts it on the box and sends it there).
    pub fn send(&mut self, cx: &mut Context<Self>) {
        self.send_as(if self.running && self.only_queues { SendAs::Queue } else { SendAs::Steer }, cx);
    }

    /// Sends what's written as `how` says: with nothing to wait for (no run, no queue), what's for
    /// after the run goes now, as 0.7's did.
    pub fn send_as(&mut self, how: SendAs, cx: &mut Context<Self>) {
        // (A conversation that takes no messages sends nothing, Return included.)
        if self.client.gate().is_held() || self.read_only { return; }
        // (Editing a waiting message, any way to send saves it in its place.)
        if self.editing.is_some() {
            return self.save_edit(cx);
        }
        // (A message's files still on their way back to the composer go with it: it's sent once
        // they're here.)
        if self.files_still_coming() {
            self.send_when_back = Some(how);
            return;
        }
        let text = self.text(cx);
        let pasted: Vec<kuvo_box::parts::Pasted> = self.field.read(cx).pasted().into_iter().map(|range| kuvo_box::parts::Pasted { start: range.start, end: range.end }).collect();
        // (A conversation's messages queue behind each other here: Send is never held for one on
        // its way. Starting one is one request at a time.)
        let session = matches!(self.target, Target::Session { .. });
        if (text.trim().is_empty() && self.quotes.is_empty() && self.attached.is_empty()) || (self.sending && !session) {
            return;
        }
        if matches!(self.target, Target::GroupChat { .. }) {
            cx.emit(ComposerEvent::Submitted);
            return;
        }
        if self.target == Target::NewBot {
            if self.needs_model() { self.say_needs_model(None, cx) } else { cx.emit(ComposerEvent::Submitted) }
            return;
        }
        let mut draft = Draft::new(BoxClient::new_id(), text.clone());
        draft.pasted = pasted;
        // The box sends a queued message at once if there is nothing to wait for.
        draft.delivery = match how {
            SendAs::Steer => Delivery::Steer,
            SendAs::Queue => Delivery::Queue,
        };
        // (Its files go with it as its box takes them, read as it goes: `go`.)
        let files = std::mem::take(&mut self.attached);
        // The agents picked from "@"'s list that are still named in it.
        draft.named = self.named_in(&draft.text);
        draft.refusal = self.models.state.as_ref().and_then(|state| state.refusal.clone());
        if self.needs_model() && !matches!(self.target, Target::Session { .. }) {
            self.attached = files;
            return self.say_needs_model(draft.refusal.clone(), cx);
        }
        self.sending = !session;
        if !session {
            let quotes = self.quotes.iter().map(|quote| (quote.text.clone(), quote.response.clone())).collect();
            self.starting = Some(Written { words: text.clone(), pasted: Vec::new(), names: self.sent_names(&files), files: files.clone(), quotes });
        }
        self.note = None;
        self.list_dismissed = None;
        self.spend_suggestion(cx);
        // (Sent from history: what was being written before ↑ comes back after it.)
        let kept = self.sent_from_history();
        self.field.update(cx, |field, cx| {
            field.set_text("", cx);
            field.set_error(None, cx);
        });
        cx.notify();
        let client = self.client.clone();
        if matches!(self.target, Target::Session { .. }) {
            cx.emit(ComposerEvent::Submitted);
        }
        match self.target.clone() {
            Target::NewBot | Target::GroupChat { .. } => unreachable!(),
            Target::Session { id, .. } => {
                // Keep the quote with the draft for display and delivery.
                let quotes = std::mem::take(&mut self.quotes);
                self.queue_draft(id, draft, text, files, quotes, cx);
                // (Should it not go, it comes back ahead of the draft, as any that can't go comes
                // back ahead of what's written since.)
                if let Some(kept) = kept {
                    self.put_kept(kept, cx);
                }
            }
            Target::New(place) => {
                // (What it replies to goes ahead of its words: a side chat started over what's
                // selected in its conversation.)
                let quotes = std::mem::take(&mut self.quotes);
                if !quotes.is_empty() {
                    draft.capture_quote(&|words| quoting::message(&quotes, words));
                }
                let model = self.model();
                let how = StartHow { worktree: self.starts_in_worktree(), approval: self.picked_approval.clone(), computer: self.on.clone() };
                let on = self.on.clone();
                // (Another computer's project starts in its folder there.)
                let place = match place {
                    StartIn::Project(project) => StartIn::Project(there(&project).to_owned()),
                    place => place,
                };
                let (paths, there, pasted) = (files.clone(), client.clone(), crate::pasted::folder(cx));
                let handing = self.home_delivery();
                // (A project put there as it starts: asked of this computer's box, which puts it
                // there and forwards the start.)
                let client = if matches!(place, StartIn::Placed(_)) { self.home.clone() } else { client };
                let names = self.sent_names(&files);
                let kept_names = names.clone();
                self.spawn(
                    cx,
                    move || {
                        // (Its files read first: one that can't go starts nothing.)
                        draft.files = message_files(&paths, &names, &handing, &there, &pasted)?;
                        let started = client.start_session(&place, model.as_ref(), &how).map_err(|error| error.to_string())?;
                        Ok::<_, String>((started, draft, model.map(|model| model.provider_id)))
                    },
                    move |this, result, cx| {
                        this.sending = false;
                        this.starting = None;
                        match result {
                            Ok((started, first, provider)) => {
                                // (The box keeps the mode picked as the next one's to start in.)
                                this.picked_approval = None;
                                cx.emit(ComposerEvent::Started(SessionStart {
                                    session: started.session,
                                    folder: started.folder,
                                    project: started.project,
                                    files,
                                    first,
                                    computer: on,
                                    provider,
                                }))
                            }
                            Err(error) => {
                                this.attach_as(files, kept_names, cx);
                                this.set_quotes(quotes, cx);
                                this.put_back(&text, Some(error), cx)
                            }
                        }
                        cx.notify();
                    },
                );
            }
        }
    }

    fn say_needs_model(&mut self, refusal: Option<String>, cx: &mut Context<Self>) {
        let choice = self.models.offered.as_ref().and_then(|offered| offered.start_choice.as_ref());
        let words = refusal.or_else(|| choice.map(|choice| choice.refusal.clone())).unwrap_or_else(|| "Choose a model to send it.".to_owned());
        self.set_note(Note { text: words.into(), warning: true }, cx);
        cx.notify();
    }

    /// The agents picked from "@"'s list that `text` still names.
    fn named_in(&self, text: &str) -> Vec<String> {
        let mut named: Vec<_> = self.named.iter().filter(|(name, _)| mentioned(text, name)).map(|(_, session)| session.clone()).collect();
        named.dedup();
        named
    }

    /// What's written, as a new bot's first message, and its files. It stays here until the bot
    /// has it ([`Self::clear_sent`]).
    pub(crate) fn first_message(&self, cx: &App) -> First {
        let text = self.text(cx);
        let mut draft = Draft::new(BoxClient::new_id(), text.clone());
        draft.pasted = self.pasted_for(&text, cx);
        draft.named = self.named_in(&text);
        First { draft, files: self.attached.clone(), names: self.sent_names(&self.attached) }
    }

    /// The bot is being made from what's written, which stays as it is meanwhile.
    pub(crate) fn set_making(&mut self, making: bool, cx: &mut Context<Self>) {
        self.sending = making;
        self.note = None;
        self.field.update(cx, |field, cx| field.set_disabled(making, cx));
        cx.notify();
    }

    /// The box what's offered is read from: the computer picked in Runs on's, or this window's.
    pub(crate) fn client(&self) -> &BoxClient {
        &self.client
    }

    pub(crate) fn queue_started(&mut self, start: &SessionStart, cx: &mut Context<Self>) {
        self.first_provider = start.provider.clone();
        self.queue_first(&start.session, start.first.clone(), start.files.clone(), cx);
    }

    pub(crate) fn queue_first(&mut self, session: &str, draft: Draft, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let text = draft.text.clone();
        self.queue_draft(session.to_owned(), draft, text, files, Vec::new(), cx);
    }

    fn queue_draft(&mut self, session: String, mut draft: Draft, text: String, files: Vec<PathBuf>, quotes: Vec<Quote>, cx: &mut Context<Self>) {
        if !quotes.is_empty() {
            draft.capture_quote(&|words| quoting::message(&quotes, words));
        }
        let words = draft.quote.clone().unwrap_or(text);
        let names = self.sent_names(&files);
        self.outgoing.push(Outgoing { id: draft.id.clone(), words, files: files.clone(), failed: None, taken: false, arrived: false, receipt_pending: false, at_box: None, for_queue: draft.delivery == Delivery::Queue && self.can_queue(), draft: draft.clone(), held: false, names: names.clone() });
        cx.emit(ComposerEvent::Outgoing);
        let carried = std::sync::Arc::new(std::sync::OnceLock::new());
        if !draft.files.is_empty() {
            let _ = carried.set(draft.files.clone());
        }
        self.to_go.push_back(Going { session, draft, files, carried, names });
        self.next_to_go(cx);
    }

    pub(crate) fn set_session_client(&mut self, client: BoxClient, delivery: DeliveryBox) {
        self.home = client.clone();
        self.client = client;
        self.set_delivery_box(delivery);
    }

    pub(crate) fn set_delivery_box(&mut self, delivery: DeliveryBox) {
        self.delivery_box = delivery;
        // (Followed again where it is now, as it's next drawn.)
        self.suggested.unfollow();
    }

    /// This computer's box, which takes a new conversation's first message to its computer.
    pub(crate) fn home_delivery(&self) -> DeliveryBox {
        DeliveryBox::new(self.home.clone(), None)
    }

    pub(crate) fn delivery_box(&self) -> &DeliveryBox {
        &self.delivery_box
    }

    pub(crate) fn take_delivery_line(&mut self, line: Option<String>, cx: &mut Context<Self>) {
        if self.delivery_line != line {
            self.delivery_line = line;
            self.quiet_line_changed(cx);
        }
    }

    /// Its conversation's computer isn't answering (`None`: it is), in the conversation's words.
    pub(crate) fn take_away_line(&mut self, line: Option<String>, cx: &mut Context<Self>) {
        if self.away_line != line {
            self.away_line = line;
            self.quiet_line_changed(cx);
            self.tell_picker(cx);
        }
    }

    /// The one quiet line: its computer not answering what was sent, else what's said of its
    /// messages waiting, else of its computer away. Its own, apart from a note said once: neither
    /// hides the other (#5103).
    fn quiet_line(&self) -> Option<Note> {
        if self.unanswered {
            return Some(Note { text: self.unanswered_words().into(), warning: true });
        }
        self.delivery_line.as_ref().map(|text| Note { text: text.clone().into(), warning: false })
            .or_else(|| self.away_line.as_ref().map(|text| Note { text: text.clone().into(), warning: true }))
    }

    fn quiet_line_changed(&mut self, cx: &mut Context<Self>) {
        self.quiet = self.quiet_line();
        cx.notify();
    }

    /// What it says, for its conversation's notice slot (#5103): a note said once, and its quiet
    /// line, each as its own notice.
    pub fn notices(&self) -> Vec<kuvo_ui::Said> {
        self.notices_with_retry(None, false)
    }

    pub(crate) fn notices_with_retry(&self, retry: Option<AnyElement>, saved: bool) -> Vec<kuvo_ui::Said> {
        let tone = |note: &Note| if note.warning { kuvo_ui::Tone::Warning } else { kuvo_ui::Tone::Info };
        let mut notices: Vec<_> = self.note.iter().map(|note| kuvo_ui::Said::new("composer-note", tone(note), note.text.clone())).collect();
        // A delivery notice can occupy the quiet line too. Retry belongs
        // only to the conversation's own away notice.
        let away = retry.zip(self.away_line.as_ref());
        if let Some(note) = &self.quiet && (away.is_none() || self.unanswered || self.delivery_line.is_some()) {
            notices.push(kuvo_ui::Said::new("composer-quiet", tone(note), note.text.clone()));
        }
        if let Some((button, line)) = away {
            let words = if saved { format!("Showing a saved copy · {line}") } else { line.clone() };
            let id = if self.unanswered || self.delivery_line.is_some() { "conversation-away-status" } else { "composer-quiet" };
            notices.push(kuvo_ui::Said::new(id, kuvo_ui::Tone::Warning, words).trailing(button));
        }
        notices
    }

    /// The next message to go, where none is on its way.
    fn next_to_go(&mut self, cx: &mut Context<Self>) {
        if self.on_its_way.is_some() {
            return;
        }
        // (One removed or edited while it waited doesn't go.)
        while let Some(going) = self.to_go.pop_front() {
            if !self.outgoing.iter().any(|outgoing| outgoing.id == going.draft.id) {
                continue;
            }
            self.go(going, cx);
            return;
        }
    }

    /// Sends one to its conversation's box, once. Taken, the next goes; its box saying no, it says
    /// why, with Edit; its box not answering, it's offered again under its id once that box is
    /// heard from (or until it's removed), and the ones after it wait (`not_answered`).
    fn go(&mut self, going: Going, cx: &mut Context<Self>) {
        let Going { session, draft, files, carried, names } = going.clone();
        let client = self.client.clone();
        let delivery = self.delivery_box.clone();
        let id = draft.id.clone();
        self.on_its_way = Some(id.clone());
        // Its files as its box takes them (`DeliveryBox::files`). One that can't be read: not sent.
        let (paths, pasted) = (files.clone(), crate::pasted::folder(cx));
        let work = move || {
            let mut draft = draft;
            if carried.get().is_none() {
                let files = message_files(&paths, &names, &delivery, &client, &pasted).map_err(NotNow::Refused)?;
                let _ = carried.set(files);
            }
            draft.files = carried.get().cloned().unwrap_or_default();
            let sent = delivery.send(&session, &draft, None);
            sent.map_err(|error| match &error {
                // (Its computer didn't wake, so nothing went. Asked again only by the user: a wake
                // that failed is never tried again by itself.)
                error if kuvo_box::boxes::wake_failed(error) => NotNow::Refused(error.to_string()),
                // (Its box said no, in its words: asking again gives the same answer.)
                kuvo_box::Error::Refused(refusal) if (400..500).contains(&refusal.status) && !matches!(refusal.status, 408 | 425 | 429) && !refusal.older_box => NotNow::Refused(error.to_string()),
                kuvo_box::Error::NotFound => NotNow::Refused(error.to_string()),
                _ => NotNow::Unanswered,
            })
        };
        self.spawn(cx, work, move |this, result, cx| {
            match result {
                Err(NotNow::Unanswered) => {
                    this.not_answered(going, cx);
                    cx.notify();
                    return;
                }
                Ok(Sent::Pending { receipt, .. }) => {
                    this.mark(&id, |outgoing| outgoing.receipt_pending = true, cx);
                    this.watch_draft_receipt(id, receipt.operation, cx);
                }
                Ok(_) => this.mark(&id, |outgoing| outgoing.taken = true, cx),
                Err(NotNow::Refused(why)) => this.mark(&id, |outgoing| if outgoing.at_box.is_none() { outgoing.failed = Some(why) }, cx),
            }
            this.on_its_way = None;
            this.answered(cx);
            this.next_to_go(cx);
            cx.notify();
        });
    }

    /// The one quiet line while its computer isn't answering.
    fn unanswered_words(&self) -> String {
        format!("{} isn’t answering · your messages will go when it’s back", self.delivery_place())
    }

    /// The computer a draft goes to, as a sentence starts with it ("This Mac", or its name).
    fn delivery_place(&self) -> String {
        place_words(&self.delivery_box.client.describe())
    }

    /// Its box didn't answer (it's restarting, or the way to it is down): it stays on its way (Edit
    /// and Remove meanwhile), the ones after it wait, one quiet line says so, and it's offered again
    /// under its id once that box is heard from (its line's hello or heartbeat): never on a timer
    /// of the app's own. From its box's answer on, its delivery is the box's to retry
    /// (docs/architecture/message-delivery.md, "Who retries").
    fn not_answered(&mut self, going: Going, cx: &mut Context<Self>) {
        let id = going.draft.id.clone();
        self.mark(&id, |outgoing| outgoing.held = true, cx);
        if !self.unanswered {
            self.unanswered = true;
            self.quiet_line_changed(cx);
        }
        let heard = self.delivery_box.client.line().next_heard();
        self.tasks.push(cx.spawn(async move |this, cx| {
            let _ = heard.recv().await;
            this.update(cx, |this, cx| {
                // (Removed or edited meanwhile: the next goes instead.)
                if this.on_its_way.as_deref() != Some(id.as_str()) {
                    return;
                }
                this.on_its_way = None;
                if this.outgoing.iter().any(|outgoing| outgoing.id == id && !outgoing.taken && outgoing.at_box.is_none()) {
                    this.to_go.push_front(going);
                }
                this.next_to_go(cx);
            }).ok();
        }));
    }

    /// Its computer answered: the quiet line goes, and the next is asked at once.
    fn answered(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.unanswered) {
            self.quiet_line_changed(cx);
        }
        let mut changed = false;
        for outgoing in &mut self.outgoing {
            changed |= std::mem::take(&mut outgoing.held);
        }
        if changed {
            cx.emit(ComposerEvent::Outgoing);
        }
    }

    /// Follow the durable receipt while the composer is showing this outgoing draft.
    fn watch_draft_receipt(&mut self, id: String, operation: String, cx: &mut Context<Self>) {
        if self.live {
            let follow = self.delivery_box.follow_receipt(&operation);
            let updates = follow.updates().clone();
            self.tasks.push(cx.spawn(async move |this, cx| {
                let _follow = follow;
                while let Ok(told) = updates.recv().await {
                    let kuvo_box::follow::Followed::Now(receipt) = told else { continue };
                    if receipt.status == DraftReceiptStatus::Pending { continue; }
                    this.update(cx, |this, cx| this.take_delivery_receipt(&id, receipt, cx)).ok();
                    break;
                }
            }));
        }
    }

    fn take_delivery_receipt(&mut self, id: &str, receipt: kuvo_box::client::DraftReceipt, cx: &mut Context<Self>) {
        self.mark(id, |outgoing| {
            outgoing.taken = receipt.status == DraftReceiptStatus::Committed;
            outgoing.receipt_pending = false;
            if receipt.status == DraftReceiptStatus::Interrupted {
                outgoing.failed = receipt.message;
            }
        }, cx);
        cx.notify();
    }

    /// Whether a message is on its way now (another waits until it's gone).
    pub fn is_sending(&self) -> bool {
        self.sending
    }

    /// Messages sent from here that the conversation doesn't have yet, in the order sent.
    pub fn outgoing(&self) -> &[Outgoing] {
        &self.outgoing
    }

    /// Those the conversation (or its queue) now has (`has`, by id: whether its copy carries
    /// files), let go: its copy takes their place. (One said not to have gone that the box has did
    /// go: its answer was lost on the way.) One whose copy came without the files sent with it
    /// keeps them, shown under its copy (`arrived`), until a copy with its own comes.
    pub fn arrived(&mut self, has: impl Fn(&str) -> Option<bool>, cx: &mut Context<Self>) {
        let before = self.outgoing.clone();
        self.outgoing.retain_mut(|outgoing| match has(&outgoing.id) {
            None => true,
            Some(false) if !outgoing.files.is_empty() => {
                outgoing.arrived = true;
                outgoing.failed = None;
                true
            }
            Some(_) => false,
        });
        if self.outgoing != before {
            cx.emit(ComposerEvent::Outgoing);
        }
    }

    /// Listing a message confirms it reached the queue. Only a transcript
    /// receipt or a confirmed take-back releases the local copy.
    pub(crate) fn queue_has(&mut self, waiting: &std::collections::HashMap<&str, &Item>, cx: &mut Context<Self>) {
        let mut changed = false;
        for outgoing in &mut self.outgoing {
            if let Some(&row) = waiting.get(outgoing.id.as_str())
                && outgoing.at_box.as_deref() != Some(row)
            {
                if row.revision > 0 && row.words != outgoing.words {
                    outgoing.words.clone_from(&row.words);
                    outgoing.draft.pasted.clear();
                }
                outgoing.at_box = Some(std::sync::Arc::new(row.clone()));
                // (Its box has had it: it went, whatever its answer said on the way.)
                outgoing.taken = true;
                outgoing.failed = None;
                outgoing.receipt_pending = false;
                changed = true;
            }
        }
        if changed {
            cx.emit(ComposerEvent::Outgoing);
        }
    }

    /// One that couldn't go, or is still here waiting for its computer, back in the composer
    /// (ahead of anything written since) to change; it doesn't go meanwhile.
    pub fn edit_unsent(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(at) = self.outgoing.iter().position(|outgoing| outgoing.id == id && (outgoing.failed.is_some() || outgoing.held)) else { return };
        let outgoing = self.outgoing.remove(at);
        self.drop_going(id, cx);
        self.take_back(id, cx);
        self.leave_history(cx);
        self.attach_as(outgoing.files, outgoing.names, cx);
        self.put_back(&outgoing.words, None, cx);
        cx.notify();
    }

    /// One still here waiting for its computer, removed: it never goes.
    pub fn remove_unsent(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(at) = self.outgoing.iter().position(|outgoing| outgoing.id == id && (outgoing.failed.is_some() || outgoing.held)) else { return };
        self.outgoing.remove(at);
        self.drop_going(id, cx);
        self.take_back(id, cx);
        cx.notify();
    }

    /// The message `id` was taken back before it went.
    pub(crate) fn take_back(&mut self, id: &str, cx: &mut Context<Self>) {
        self.taken_back.insert(id.to_owned());
        cx.emit(ComposerEvent::Outgoing);
    }

    pub(crate) fn took_back(&self, id: &str) -> bool {
        self.taken_back.contains(id)
    }

    /// `id` isn't to go: out of what's to go, and, waiting to be asked again, the next goes instead.
    fn drop_going(&mut self, id: &str, cx: &mut Context<Self>) {
        self.to_go.retain(|going| going.draft.id != id);
        if self.on_its_way.as_deref() == Some(id) && self.outgoing.iter().all(|outgoing| outgoing.id != id) {
            // (Waiting to be asked again: not asked. One that reached its box meanwhile its box
            // takes once, as it would any.)
            self.delivery_box.client.take_back(&[id.to_owned()]);
            self.on_its_way = None;
            self.next_to_go(cx);
        }
    }

    fn mark(&mut self, id: &str, change: impl FnOnce(&mut Outgoing), cx: &mut Context<Self>) {
        if let Some(outgoing) = self.outgoing.iter_mut().find(|outgoing| outgoing.id == id) {
            change(outgoing);
            cx.emit(ComposerEvent::Outgoing);
        }
    }

    /// One taken back from its box (Edit or Remove while it waited): it isn't on its way any more.
    pub fn let_go(&mut self, id: &str, cx: &mut Context<Self>) {
        self.forget(id, cx);
    }

    fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.outgoing.len();
        self.outgoing.retain(|outgoing| outgoing.id != id);
        if self.outgoing.len() != before {
            cx.emit(ComposerEvent::Outgoing);
        }
    }

    /// Shows `note` under the composer, until what's written changes.
    fn set_note(&mut self, note: Note, cx: &mut Context<Self>) {
        self.note = Some(note);
        self.noted = self.text(cx);
    }

    /// What was written, back in the field (ahead of anything written since), with why.
    fn put_back(&mut self, text: &str, error: Option<String>, cx: &mut Context<Self>) {
        let now = self.text(cx);
        let joined = ahead_of(text, &now);
        self.field.update(cx, |field, cx| {
            field.set_text(joined, cx);
            field.set_error(error.map(SharedString::from), cx);
        });
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if matches!(self.target, Target::GroupChat { .. }) {
            cx.emit(ComposerEvent::StopRequested);
            return;
        }
        let Target::Session { id, .. } = self.target.clone() else { return };
        cx.emit(ComposerEvent::StopRequested);
        let client = self.client.clone();
        // (What's still on its way goes with it: its box holds it as it comes.)
        let on_its_way: Vec<String> = self.on_its_way.iter().cloned().collect();
        let turn = self.turn.clone();
        self.spawn(cx, move || client.stop_session(&id, turn.as_deref(), &on_its_way), |this, result, cx| {
            if let Err(error) = result {
                this.set_note(Note { text: format!("It didn’t stop: {error}").into(), warning: true }, cx);
                cx.notify();
            }
        });
    }

    /// A message taken back from the queue to edit: what its box says goes back (`draft`: a
    /// command with its arguments, say) ahead of anything written since, and every file it went
    /// with, in the strip to keep, take off or add to (`attachable`). One that can't come back is
    /// said, by name.
    pub fn restore(&mut self, words: &str, files: &[File], cx: &mut Context<Self>) {
        // (A message sent before, brought back with ↑, gives way to it: what was being written
        // comes back first.)
        self.leave_history(cx);
        self.put_back(words, None, cx);
        cx.notify();
        self.bring_back(files, cx);
    }

    /// `files` a message went with, read again from where its box keeps them and attached
    /// (`attachable`), each under the name it went with. One that can't be read any more stays
    /// behind, said by name. Sent meanwhile, it goes once they're here (`files_coming`).
    fn bring_back(&mut self, files: &[File], cx: &mut Context<Self>) {
        if files.is_empty() {
            return;
        }
        let (client, here, folder, files) = (self.client.clone(), self.client.here(), crate::pasted::folder(cx), files.to_vec());
        let generation = self.attachment_generation;
        self.files_coming = match self.files_coming {
            Some((coming, reads)) if coming == generation => Some((generation, reads + 1)),
            _ => Some((generation, 1)),
        };
        self.spawn(
            cx,
            move || files.iter().map(|file| attachable(file, &client, here, &folder).map(|path| (path, file_name(file))).ok_or_else(|| file_name(file))).collect::<Vec<_>>(),
            move |this, back, cx| {
                // (A fresh draft meanwhile, sent or cleared: they aren't its.)
                if this.attachment_generation != generation {
                    return;
                }
                this.files_coming = match this.files_coming {
                    Some((coming, reads)) if coming == generation && reads > 1 => Some((generation, reads - 1)),
                    _ => None,
                };
                let (paths, lost): (Vec<_>, Vec<_>) = back.into_iter().partition(Result::is_ok);
                // (Each under the name it went with, which its words say, where that's free.)
                let (paths, names): (Vec<PathBuf>, Vec<(PathBuf, String)>) = paths.into_iter().flatten().map(|(path, name)| (path.clone(), (path, name))).unzip();
                this.attach_as(paths, names, cx);
                let lost: Vec<String> = lost.into_iter().filter_map(Result::err).collect();
                if !lost.is_empty() {
                    let names = lost.iter().map(|name| format!("“{name}”")).collect::<Vec<_>>().join(", ");
                    this.set_note(Note { text: format!("{names} couldn’t come back with it: attach {} again to send {}.", if lost.len() == 1 { "it" } else { "them" }, if lost.len() == 1 { "it" } else { "them" }).into(), warning: true }, cx);
                    // (A send waiting for them doesn't go without them: it stays, saying so.)
                    this.send_when_back = None;
                }
                if this.files_coming.is_none() && let Some(how) = this.send_when_back.take() {
                    this.send_as(how, cx);
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn restore_queue_removal(&mut self, removed: &kuvo_box::queue::Removed, cx: &mut Context<Self>) {
        if removed.receipt.as_ref().is_none_or(|receipt| self.restored_queue_receipts.insert(receipt.clone())) {
            self.restore(&removed.draft, removed.attached.as_deref().unwrap_or(&removed.files), cx);
        }
    }

    pub(crate) fn acknowledged_queue_removal(&mut self, receipt: &str) {
        self.restored_queue_receipts.remove(receipt);
    }

    /// Whether the files of what's written are still on their way back to it (`bring_back`).
    pub(crate) fn files_still_coming(&self) -> bool {
        self.files_coming.is_some_and(|(coming, _)| coming == self.attachment_generation)
    }

    /// Start a fresh attachment draft, invalidating pending paste and copy completions.
    pub fn clear_attachments(&mut self, cx: &mut Context<Self>) {
        self.attachment_generation += 1;
        self.send_when_back = None;
        self.item_files_pending = 0;
        self.item_files_failed = None;
        self.item_keys.clear();
        self.item_key = 0;
        self.attached.clear();
        // (Their names are free again at once: a file attached next takes its own.)
        self.sync_names();
        self.note = None;
        cx.notify();
    }

    /// Whether an item's description takes files (its computer keeps them, as its box says): where
    /// it doesn't, there's simply nothing to paste or drop them into.
    pub fn set_attaching(&mut self, attaching: bool, cx: &mut Context<Self>) {
        self.item_attaching = attaching;
        self.field.update(cx, |field, _| field.set_takes_files(attaching));
        cx.notify();
    }

    /// What goes with what's written: files and pictures, in order.
    pub fn item_attaching(&self) -> bool {
        self.item_attaching
    }

    pub(crate) fn waiting_for_item_files(&self) -> bool {
        self.item_files_pending != 0
    }

    /// A picture still being added, kept so (the shots).
    pub fn adding_for_shot(&mut self) {
        self.begin_files();
    }

    /// Why a file couldn't be added since this was last asked, for what was to go with it.
    pub(crate) fn take_item_files_failed(&mut self) -> Option<String> {
        self.item_files_failed.take()
    }

    /// Says under an item's field, until what's written changes, why it didn't go.
    pub(crate) fn say_unsent(&mut self, words: String, cx: &mut Context<Self>) {
        self.set_note(Note { text: words.into(), warning: true }, cx);
        cx.notify();
    }

    /// A comment went as `sent` with the files under `keys`: they go from its box, and what was
    /// written or added since stays.
    pub(crate) fn item_sent(&mut self, sent: &str, keys: &[usize], cx: &mut Context<Self>) {
        let text = self.field.read(cx).text().to_owned();
        let more = text != sent || self.waiting_for_item_files() || self.item_keys.iter().any(|key| !keys.contains(key));
        if !more {
            self.clear_attachments(cx);
            return self.field.update(cx, |field, cx| field.set_text("", cx));
        }
        if let Some(rest) = text.strip_prefix(sent) {
            self.field.update(cx, |field, cx| field.set_text(rest.trim_start().to_owned(), cx));
            for key in keys { self.detach(*key, cx); }
        }
    }

    fn begin_files(&mut self) -> u64 {
        self.item_files_failed = None;
        if self.item_editor { self.item_files_pending += 1; }
        self.attachment_generation
    }

    fn finish_files(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if generation != self.attachment_generation { return false; }
        if self.item_editor {
            self.item_files_pending -= 1;
            cx.notify();
        }
        true
    }

    /// Restore an item editor's files under the same keys as in its text. Removing a file
    /// can leave gaps, so the next key follows the greatest one still in use.
    pub(crate) fn restore_item_files(&mut self, draft: &crate::unsent::Written, cx: &mut Context<Self>) {
        for (path, name) in &draft.names {
            let Ok(key) = name.parse::<usize>() else { continue };
            let Some(next) = key.checked_add(1) else { continue };
            if draft.files.contains(path) && !self.item_keys.contains(&key) {
                self.item_key = self.item_key.max(next);
                self.item_keys.push(key);
                self.attached.push(path.clone());
            }
        }
        cx.notify();
    }

    pub fn item_attachments(&self) -> impl Iterator<Item = (usize, &PathBuf)> {
        self.item_keys.iter().copied().zip(&self.attached)
    }

    /// What its box said of each file it holds, which a conversation reads too, for the files its
    /// messages carry: one tile, in the composer and in what was sent.
    pub fn previews(&self) -> &Entity<tiles::Previews> {
        &self.previews
    }

    pub fn attached(&self) -> &[PathBuf] {
        &self.attached
    }

    /// The files with what's written as their box takes them, or why one can't go. Reads them, so
    /// it's called off the window's thread.
    pub(crate) fn read_files(&self, client: BoxClient, cx: &App) -> impl FnOnce() -> Result<Vec<File>, String> + Send + 'static {
        let (paths, names, pasted) = (self.attached.clone(), self.sent_names(&self.attached), crate::pasted::folder(cx));
        move || message_files(&paths, &names, &DeliveryBox::new(client.clone(), None), &client, &pasted)
    }

    /// Files and pictures to go with what's written (put back, restored). Folders aren't files to
    /// send; one already here isn't added twice. The pictures' names among them are in the words
    /// already.
    pub fn attach(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        self.attach_as(paths.into_iter().filter(|path| !path.is_dir()), Vec::new(), cx);
    }

    /// Restore previously attached files under their saved names, even when a path
    /// no longer resolves to a file. Send checks that it can still be read.
    pub(crate) fn attach_as(&mut self, paths: impl IntoIterator<Item = PathBuf>, names: Vec<(PathBuf, String)>, cx: &mut Context<Self>) {
        self.sync_names();
        self.wanted.extend(names);
        let mut added = Vec::new();
        for path in paths {
            if !self.attached.contains(&path) {
                self.attached.push(path.clone());
                added.push(path);
            }
        }
        if !self.item_editor {
            self.read_tiles(added, None, cx);
        }
        cx.notify();
    }

    /// Files and pictures you just attached (picked, dropped, pasted): each one's name ("[crash.log]")
    /// written where you're writing, as its box names it, so you and the agent can say which you
    /// mean (#5269; 0.7 named only pictures, "[Image 2]").
    /// One from another app's data (a picture dragged from Notes) is copied into this app's own
    /// folder at once, while you hand it over: read later, by the box, macOS would say Kuvo is
    /// accessing another app's data.
    pub fn attach_named(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        self.attach_named_into(Writing::Message, paths.into_iter().collect(), cx);
    }

    fn attach_named_into(&mut self, into: Writing, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !paths.iter().any(|path| crate::pasted::is_another_apps(path)) {
            return self.name_attached(into, paths, cx);
        }
        // (Copied off the UI thread; in the order they came.)
        let folder = crate::pasted::folder(cx);
        let copy = move || {
            paths.into_iter().map(|path| if crate::pasted::is_another_apps(&path) { crate::pasted::keep_copy(&path, &folder, std::time::SystemTime::now()).unwrap_or(path) } else { path }).collect::<Vec<_>>()
        };
        let generation = self.begin_files();
        self.spawn(cx, copy, move |this, paths, cx| { if this.finish_files(generation, cx) { this.name_attached(into, paths, cx); } });
    }

    fn name_attached(&mut self, into: Writing, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // (One kept for a reply that's gone meanwhile, added or let go: the message's.)
        let into = match into {
            Writing::Reply(id) if self.reply.as_ref().is_none_or(|reply| reply.id != id) => Writing::Message,
            into => into,
        };
        if let Writing::Reply(_) = into {
            let Some(reply) = self.reply.as_mut() else { return };
            let mut added = Vec::new();
            for path in paths {
                if path.is_dir() || reply.attached.contains(&path) || self.attached.contains(&path) {
                    continue;
                }
                reply.attached.push(path.clone());
                added.push(path);
            }
            self.read_tiles(added, Some(into), cx);
            cx.notify();
            return;
        }
        if self.item_editor {
            if !self.item_attaching { return; }
            let mut anchors = Vec::new();
            for path in paths {
                if path.is_dir() || self.attached.contains(&path) { continue; }
                let name = path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
                anchors.push(crate::queue::attachments::draft_marker(self.item_key, &name));
                self.item_keys.push(self.item_key);
                self.item_key += 1;
                self.attached.push(path);
            }
            if !anchors.is_empty() {
                self.field.update(cx, |field, cx| {
                    let selection = field.selection();
                    let text = field.text();
                    let lead = if selection.start == 0 || text[..selection.start].ends_with('\n') { "" } else { "\n" };
                    field.replace_selection(&format!("{lead}{}
", anchors.join("\n")), cx);
                });
            }
            cx.notify();
            return;
        }
        let mut added = Vec::new();
        for path in paths {
            if path.is_dir() || self.attached.contains(&path) {
                continue;
            }
            self.attached.push(path.clone());
            added.push(path);
        }
        // (Not into a "!" command, which is the shell's.)
        let into = (!self.text(cx).starts_with('!')).then_some(Writing::Message);
        self.read_tiles(added, into, cx);
        cx.notify();
    }

    /// What ⌘V brought that isn't text: files copied in the Finder, attached; a picture (a copied
    /// screenshot, an image copied from a browser), kept as a file to attach (`pasted`). One that
    /// can't be says so under the composer.
    pub fn paste(&mut self, pasted: Pasted, cx: &mut Context<Self>) {
        self.paste_into(Writing::Message, pasted, cx);
    }

    fn paste_into(&mut self, into: Writing, pasted: Pasted, cx: &mut Context<Self>) {
        match pasted {
            Pasted::Files(paths) => self.attach_named_into(into, paths, cx),
            Pasted::Picture(image) => {
                let folder = crate::pasted::folder(cx);
                let generation = self.begin_files();
                self.spawn(cx, move || crate::pasted::save(&image, &folder, std::time::SystemTime::now()), move |this, saved, cx| {
                    if !this.finish_files(generation, cx) { return; }
                    match saved {
                        Ok(path) => this.attach_named_into(into, vec![path], cx),
                        Err(error) => {
                            if this.item_editor { this.item_files_failed = Some(error.clone()); }
                            this.set_note(Note { text: error.into(), warning: true }, cx);
                            cx.notify();
                        }
                    }
                });
            }
        }
    }

    /// Replies to `text` (a message, or what's selected in one) with no words of its own yet: it
    /// goes above what you write as a chip, and ahead of it as it's sent (what you write then
    /// answers it). The same quoted twice is there once.
    pub fn quote(&mut self, text: &str, cx: &mut Context<Self>) {
        self.add_quote(Quote::new(text.trim()), cx);
    }

    /// `quote` joins the message, as a chip over the field ("With reply" when it has words). One
    /// already there takes the new reply, where it has one.
    pub fn add_quote(&mut self, quote: Quote, cx: &mut Context<Self>) {
        if quote.text.is_empty() {
            return;
        }
        match self.quotes.iter_mut().find(|each| each.text == quote.text) {
            Some(each) if !quote.response.trim().is_empty() => each.response = quote.response,
            Some(_) => {}
            None => self.quotes.push(quote),
        }
        cx.notify();
    }

    /// Opens a reply to `text` (what's selected in the conversation), in its own box beside it:
    /// its field takes the keyboard (`reply_field`), and pictures pasted or dropped in it, as the
    /// composer's own field does. Return there adds the quote with the reply (`commit_reply`).
    pub fn start_reply(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let to = match &self.target {
            Target::GroupChat { .. } => "Reply…".to_owned(),
            _ => "Reply to the agent…".to_owned(),
        };
        let atoms = names::name_atoms(self.names.clone());
        let field = cx.new(|cx| {
            let field = TextField::new(cx).counted_by_owner().multi_line(1, 6).bare().submits_on_enter(true).placeholder(to);
            let mut field = field.takes_files();
            field.set_atoms(atoms, cx);
            field
        });
        let events = cx.subscribe(&field, |this: &mut Composer, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.commit_reply(cx),
            TextFieldEvent::Cancel => this.cancel_reply(cx),
            TextFieldEvent::Changed => cx.notify(),
        });
        let removed = cx.subscribe(&field, |this: &mut Composer, _, removed: &AtomsRemoved, cx| this.forget_named(&removed.0, cx));
        self.replies += 1;
        let id = self.replies;
        let pasted = cx.subscribe(&field, move |this: &mut Composer, _, pasted: &Pasted, cx| this.paste_into(Writing::Reply(id), pasted.clone(), cx));
        self.reply = Some(Reply { id, text, field, attached: Vec::new(), _events: [events, pasted, removed] });
        cx.notify();
    }

    /// The reply being written, and what it quotes.
    pub fn reply_field(&self) -> Option<Entity<TextField>> {
        self.reply.as_ref().map(|reply| reply.field.clone())
    }

    pub fn replying_to(&self) -> Option<&str> {
        self.reply.as_ref().map(|reply| reply.text.as_str())
    }

    /// What goes with the reply being written.
    pub fn reply_attached(&self) -> &[PathBuf] {
        self.reply.as_ref().map_or(&[], |reply| reply.attached.as_slice())
    }

    /// The reply written joins the message: its quote as a chip over the field, its pictures with
    /// the message's; the keyboard back in the composer's field.
    pub fn commit_reply(&mut self, cx: &mut Context<Self>) {
        let Some(reply) = self.reply.take() else { return };
        let response = reply.field.read(cx).text().trim().to_owned();
        self.attached.extend(reply.attached);
        self.add_quote(Quote { text: reply.text, response }, cx);
        self.focus_field = true;
        cx.notify();
    }

    /// The reply let go, and what was attached to it.
    pub fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        if self.reply.take().is_some() {
            self.sync_names();
            cx.notify();
        }
    }

    /// What you're replying to, in order, each with your reply.
    pub fn quotes(&self) -> Vec<Quote> {
        self.quotes.clone()
    }

    /// `quotes` in place of what's there.
    fn set_quotes(&mut self, quotes: Vec<Quote>, cx: &mut Context<Self>) {
        self.quotes = quotes;
        cx.notify();
    }

    /// Takes quote `at` off, and the pictures its reply names with it.
    pub fn unquote(&mut self, at: usize, cx: &mut Context<Self>) {
        if at >= self.quotes.len() {
            return;
        }
        let quote = self.quotes.remove(at);
        for name in self.names_in(&quote.response) {
            if let Some(path) = self.references.iter().find(|(_, each)| *each == name).map(|(path, _)| path.clone()) {
                self.attached.retain(|each| *each != path);
                self.unname(&name, cx);
            }
        }
        cx.notify();
    }

    /// Every quote taken off (Remove All).
    pub fn unquote_all(&mut self, cx: &mut Context<Self>) {
        while !self.quotes.is_empty() {
            self.unquote(self.quotes.len() - 1, cx);
        }
    }

    /// What you're replying to, above the field: a chip each, its words on one line, "With reply"
    /// where you replied, × to take it off; with several, Remove All. A long list scrolls.
    fn quote_cards(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.quotes.is_empty() {
            return None;
        }
        let c = cx.theme().colors.clone();
        let chips = self.quotes.iter().enumerate().map(|(at, quote)| {
            kuvo_ui::QuoteChip::new("quote", at, &quote.text).with_reply(!quote.response.trim().is_empty()).on_remove(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                this.unquote(at, cx);
            }))
        });
        let header = (self.quotes.len() > 1).then(|| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(format!("{} quotes", self.quotes.len()))
                .child(div().debug_selector(|| "quotes-remove-all".into()).child(Button::new("quotes-remove-all", "Remove All").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.unquote_all(cx)))))
        });
        Some(
            div()
                .debug_selector(|| "quotes".into())
                .flex()
                .flex_col()
                .gap(space::S1)
                .mr(space::S1)
                .children(header)
                .child(div().id("quote-list").max_h(px(200.)).overflow_y_scroll().flex().flex_col().gap(space::S1_5).children(chips))
                .into_any_element(),
        )
    }

    /// The reply box's inside, for the conversation to draw beside what it quotes: the quote's
    /// first lines, the field, what's attached to it, and Send.
    pub fn reply_box(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let reply = self.reply.as_ref()?;
        let c = cx.theme().colors.clone();
        let client = self.preview_client();
        let strip = tiles::strip(&reply.attached.clone(), &self.previews, &client, reply.field.focus_handle(cx), |this: &mut Composer, at, cx| this.detach_from_reply(at, cx), cx);
        let written = !reply.field.read(cx).text().trim().is_empty() || !reply.attached.is_empty();
        Some(
            div()
                .debug_selector(|| "quote-reply-box".into())
                .w(px(380.))
                .flex()
                .flex_col()
                .gap(space::S2)
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_to_reply(paths.paths().to_vec(), cx)))
                .child(
                    div()
                        .flex()
                        .gap(space::S2)
                        .child(div().flex_none().w(px(3.)).rounded(px(2.)).bg(c.border_strong))
                        .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).line_clamp(2).child(reply.text.clone())),
                )
                .children(strip)
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap(space::S2)
                        .child(div().flex_1().min_w_0().debug_selector(|| "quote-reply-field".into()).child(reply.field.clone()))
                        .child(div().debug_selector(|| "quote-reply-send".into()).child(
                            Button::icon_only("quote-reply-send", IconName::ArrowUp, "Add to Message").accent().pill().size(ButtonSize::Small).disabled(!written).on_click(cx.listener(|this, _, _, cx| this.commit_reply(cx))),
                        )),
                )
                .into_any_element(),
        )
    }

    /// Takes a file off the reply being written (its ×), and its name with it.
    fn detach_from_reply(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(reply) = self.reply.as_mut() else { return };
        if at >= reply.attached.len() {
            return;
        }
        let path = reply.attached.remove(at);
        if let Some(name) = self.reference(&path).map(str::to_owned) {
            self.unname(&name, cx);
        }
        cx.notify();
    }

    /// Files and pictures put in the reply being written (pasted, dropped): each picture named
    /// where you're writing in it, after the message's own.
    pub fn attach_to_reply(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(id) = self.reply.as_ref().map(|reply| reply.id) else { return };
        self.attach_named_into(Writing::Reply(id), paths, cx);
    }

    /// Takes a file off the message (its ×), and its name with it.
    pub fn detach(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.item_editor {
            let Some(index) = self.item_keys.iter().position(|key| *key == at) else { return };
            self.item_keys.remove(index);
            self.attached.remove(index);
            self.field.update(cx, |field, cx| {
                let ranges = crate::queue::attachments::draft_ranges(field.text(), at);
                for range in ranges.into_iter().rev() {
                    field.select_range(range, cx);
                    field.replace_selection("", cx);
                }
            });
            cx.notify();
            return;
        }
        if at < self.attached.len() {
            let path = self.attached.remove(at);
            if let Some(name) = self.reference(&path).map(str::to_owned) {
                self.unname(&name, cx);
            }
            cx.notify();
        }
    }

    /// The system's file picker, for files and pictures to attach.
    pub fn pick_files(&mut self, cx: &mut Context<Self>) {
        let generation = self.begin_files();
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let picked = picked.await;
            this.update(cx, |this, cx| {
                if (!this.item_editor || this.finish_files(generation, cx)) && let Ok(Ok(Some(paths))) = picked {
                    this.attach_named(paths, cx);
                }
            }).ok();
        }));
    }

    /// What's attached, over the field: a tile each (`tiles::strip`).
    pub(crate) fn attachments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let client = self.preview_client();
        tiles::strip(&self.attached, &self.previews, &client, self.focus_handle(cx), |this: &mut Composer, at, cx| {
            if this.item_editor {
                let Some(key) = this.item_keys.get(at).copied() else { return };
                this.detach(key, cx);
            } else {
                this.detach(at, cx);
            }
        }, cx)
    }

    /// The mention being typed, if one is, and what the box suggests for it: read as it changes.
    fn read_mentions(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if matches!(self.target, Target::GroupChat { .. }) {
            self.mentions.clear();
            if let Some((_, query)) = mention_query(&text) {
                let query = query.to_lowercase();
                self.mentions.extend(self.group_chat_members.iter().filter(|m| m.title.to_lowercase().contains(&query)).cloned());
            }
            return;
        }
        let place = match &self.target {
            Target::Session { id, .. } => Some(id.clone()),
            Target::New(_) if !self.item_editor => None,
            Target::NewBot => None,
            _ => return,
        };
        let typed = mention_query(&text).map(|(_, query)| query.to_owned());
        if typed == self.mentions_for {
            return;
        }
        self.mentions_for = typed.clone();
        self.mention_reads += 1;
        // What was suggested for what was typed before goes: the list waits for the box's answer.
        self.mentions.clear();
        let read = self.mention_reads;
        let Some(query) = typed else {
            self.mention_pending = false;
            return;
        };
        // Until the box answers, Return and Tab wait with the list rather than send the mention
        // half typed.
        self.mention_pending = true;
        let client = self.client.clone();
        let ask = move || client.mentions(place.as_deref(), &query);
        if self.live {
            // Asked once typing pauses a moment, not on every key.
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(MENTION_PAUSE).await;
                if this.read_with(cx, |this, _| this.mention_reads != read).unwrap_or(true) {
                    return;
                }
                let found = cx.background_executor().spawn(async move { ask() }).await;
                this.update(cx, |this, cx| {
                    if this.mention_reads == read {
                        this.mentions = found.unwrap_or_default();
                        this.mention_pending = false;
                        cx.notify();
                    }
                })
                .ok();
            }));
        } else {
            // (Tests and shots: at once, as the box would answer.)
            self.mentions = ask().unwrap_or_default();
            self.mention_pending = false;
        }
    }

    /// What the list over the field offers now: what "@" suggests while a mention's being
    /// typed. Each as it shows: its name, and what's beside it.
    pub fn shown_offers(&self, cx: &App) -> Vec<Offer> {
        let text = self.text(cx);
        if mention_query(&text).is_some() && self.list_dismissed.as_deref() != Some(text.as_str()) {
            return self.mentions.iter().map(|mention| Offer {
                name: mention.title.clone(),
                summary: mention.bot.as_ref().and_then(|bot| crate::bot_face::sandbox_words(&bot.id, cx))
                    .or_else(|| mention.detail.clone()).unwrap_or_default(),
                bot: mention.bot.clone(),
                icon: match mention.kind.as_str() {
                    "bot" if mention.bot.is_some() => None,
                    "bot" => Some(IconName::Bot),
                    _ => Some(IconName::Message),
                },
            }).collect();
        }
        Vec::new()
    }

    /// Puts mention `at` in place of the one being typed, and a space after it; an agent picked is
    /// named when it's sent.
    fn mention_pick(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let Some((start, _)) = mention_query(&text) else { return };
        let Some(mention) = self.mentions.get(at.min(self.mentions.len().saturating_sub(1))).cloned() else { return };
        if let Some(session) = &mention.session {
            self.named.retain(|(text, _)| text != &mention.text);
            self.named.push((mention.text.clone(), session.clone()));
        }
        let joined = format!("{}{} ", &text[..start], mention.text);
        self.list_dismissed = Some(joined.clone());
        self.field.update(cx, |field, cx| field.set_text(joined, cx));
        window.focus(&self.field.focus_handle(cx), cx);
        cx.notify();
    }

    fn list_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.shown_offers(cx).len() as isize;
        if count > 0 {
            self.list_at = (self.list_at as isize + by).rem_euclid(count) as usize;
            self.list_scroll.scroll_to_item(self.list_at);
            cx.notify();
        }
    }

    /// Puts offer `at` in the field, ready for what follows it.
    fn list_pick(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shown_offers(cx).is_empty() {
            self.mention_pick(at, window, cx);
        }
    }

    fn offers_list(&self, offers: &[Offer], cx: &mut Context<Self>) -> AnyElement {
        let rows = offers.iter().enumerate().map(|(ix, offer)| {
            let item = kuvo_ui::PickerItem::new(SharedString::from(format!("mention-{ix}")), offer.name.clone())
                .detail(offer.summary.clone())
                .highlighted(ix == self.list_at)
                .on_click(cx.listener(move |this, _, window, cx| this.list_pick(ix, window, cx)));
            if let Some(bot) = &offer.bot {
                let selector = format!("mention-face-{}", bot.id);
                let face = crate::bot_face::bot_face(&bot.id, &bot.look, kuvo_ui::AvatarSize::Tiny.pixels());
                return item.leading(div().debug_selector(move || selector).child(face));
            }
            match offer.icon {
                Some(icon) => item.leading_icon(icon),
                None => item,
            }
        });
        let list = div()
            .id("mention-list")
            .debug_selector(|| "mention-list".into())
            .track_scroll(&self.list_scroll)
            .overflow_y_scroll()
            .max_h(px(30. * LIST_MOST as f32) + kuvo_ui::popover::CARD_INSET * 2.)
            .p(kuvo_ui::popover::CARD_INSET)
            .children(rows);
        div()
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .mb(space::S2)
            .popover_shell(cx)
            .child(list)
            .into_any_element()
    }

    /// What the picker offers here, worked out once for what the box last said.
    /// (A list not read for its conversation, unscoped, has both sides': its side's are kept.)
    fn catalog(&mut self) -> Arc<Catalog> {
        if let Some(catalog) = &self.catalog {
            return catalog.clone();
        }
        let side = match &self.target {
            Target::Session { place, .. } => Some(Side::of(*place)),
            Target::New(_) | Target::NewBot | Target::GroupChat { .. } => None,
        };
        let catalog = Arc::new(self.models.offered.as_ref().map(|offered| Catalog::new(offered, |model| self.models.offered.as_ref().is_some_and(|offered| offered.scoped) || side.is_none_or(|side| model.side == side))).unwrap_or_default());
        self.catalog = Some(catalog.clone());
        catalog
    }

    /// The picker, as it opens: what the box offers, the model now marked, your stars.
    fn model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ModelPicker> {
        self.wake_for_models(cx);
        let catalog = self.catalog();
        let starred = self.models.offered.as_ref().and_then(|offered| offered.starred.clone());
        let notice = self.picker_notice();
        // The conversation's model where it can't run here: why, over the list, with its box's
        // action. (Where that's a sign-in, the bar asks for it.)
        let unavailable = match self.unavailable().filter(|_| self.needed().is_none()) {
            Some(unavailable) => {
                let this = cx.entity().downgrade();
                let action = unavailable.action.map(|action| {
                    let on_action: crate::model_picker::OnAction = Rc::new(move |window: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            this.model_menu.close(window, cx);
                            this.take_model_action(cx);
                        })
                        .ok();
                    });
                    (SharedString::from(action.label), on_action)
                });
                Some((SharedString::from(unavailable.why), action))
            }
            None => None,
        };
        // Another side's models (the engine's, or the coding agents') carry the conversation
        // over to a new session there, which this app can't do yet.
        let note = self.picker_note();
        let signs_in = self.picker_signs_in(cx);
        let catalog_states = self.models.offered.as_ref().map(Offered::catalog_states).unwrap_or_default();
        let (this, kept) = (cx.entity().downgrade(), cx.entity().downgrade());
        let (current, client) = (self.model(), self.client.clone());
        self.read_models_with(true, cx);
        let follow = self.live && matches!(self.target, Target::New(_) | Target::NewBot);
        let refresh = cx.entity().downgrade();
        // Reasoning: the model's efforts, where it can be changed here (shown once the list is,
        // where where it runs is found after it opens).
        let reasoning: Option<crate::model_picker::OnEffort> = Some({
            let this = cx.entity().downgrade();
            Rc::new(move |effort: Option<String>, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    if this.can_pick() && let Some(model) = this.model() {
                        this.pick(ModelRef { variant: effort, ..model }, cx);
                    }
                })
                .ok();
            }) as crate::model_picker::OnEffort
        });
        // The permissions: the conversation's mode, as its box shows it (a subagent's is its
        // conversation's, shown and not changed here).
        let permissions = self.approval().map(|shown| {
            let this = cx.entity().downgrade();
            crate::model_picker::Permissions {
                shown,
                pick: Rc::new(move |approval, _, cx| {
                    this.update(cx, |this, cx| this.pick_approval(approval, cx)).ok();
                }),
            }
        });
        cx.new(|cx| {
            let picker = ModelPicker::new(
                catalog,
                starred,
                current,
                Some(client),
                Rc::new(move |picked, _, cx| {
                    if let Some(picked) = picked {
                        this.update(cx, |this, cx| this.pick(picked, cx)).ok();
                    }
                }),
                window,
                cx,
            )
            .save_together(matches!(self.target, Target::Session { .. }))
            .reasoning(reasoning, false)
            .with_speed()
            .permissions(permissions)
            .notice(notice)
            .unavailable(unavailable)
            .catalog_states(catalog_states)
            .note(note)
            .signs_in(signs_in)
            .on_starred(Rc::new(move |starred: Vec<Starred>, cx| {
                kept.update(cx, |this, _| {
                    if let Some(offered) = this.models.offered.as_mut() {
                        offered.starred = Some(starred);
                    }
                })
                .ok();
            }));
            if follow {
                picker.follow_models(move |cx| { refresh.update(cx, |this, cx| this.read_models(cx)).ok(); }, cx)
            } else {
                picker
            }
        })
    }

    /// Opens the model picker (⇧⌘M, and shots).
    pub fn open_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<ModelPicker>> {
        if self.chip_label().is_none() || self.client.gate().is_held() || self.model_menu.is_open() || self.model_fixed() || self.read_only {
            return None;
        }
        let picker = self.model_picker(window, cx);
        self.model_menu.open(picker.clone(), window, cx);
        cx.notify();
        Some(picker)
    }

    /// Whether its agent picks its model (a coding agent's subagent), as its box says: named, with
    /// no choice offered.
    pub fn model_fixed(&self) -> bool {
        self.models.state.as_ref().is_some_and(|state| state.fixed)
    }

    /// "✲ Opus 5.5 High": the model's provider, name and effort, opening the picker, where its
    /// permissions and speed are too (#975).
    fn model_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let name = self.chip_label()?;
        if self.read_only || self.model_fixed() {
            return Some(crate::model_picker::model_chip_said(self.chip_words(name), cx));
        }
        Some(crate::model_picker::model_chip(self.chip_words(name), self.client.gate().is_held() || (self.sending && self.target == Target::NewBot), &self.model_menu, |this: &mut Composer, window, cx| this.model_picker(window, cx), cx))
    }

    /// What the chip says beside the model's name: its provider and effort, and why the
    /// conversation asks first for now, where it does.
    pub fn chip_words(&self, name: String) -> crate::model_picker::ChipWords {
        let model = self.model().filter(|_| !self.needs_model());
        let effort = model.as_ref().and_then(|model| {
            let picked = model.variant.as_deref();
            if matches!(self.target, Target::Session { .. }) {
                effort_beside(picked, self.models.state.as_ref().and_then(|state| state.effective_effort.as_deref()))
            } else {
                effort_beside(picked.filter(|_| !self.efforts().is_empty()), None)
            }
        });
        // (The bar says it, where it's a sign-in.)
        let unavailable = self.unavailable().filter(|_| self.needed().is_none()).map(Unavailable::on_chip);
        crate::model_picker::ChipWords { provider: model.map(|model| model.provider_id), name, effort, approval: self.approval(), unavailable }
    }

    /// The conversation's model where its box says it can't run on the computer it's on (its
    /// agent not signed in there, say) and another can be picked: what the chip says beside its
    /// name, the box's words for why, and what it offers doing about it. None where it runs, or
    /// where the chip asks for a model already.
    pub fn unavailable(&self) -> Option<Unavailable> {
        if !matches!(self.target, Target::Session { .. }) || self.needs_model() {
            return None;
        }
        Unavailable::of(self.models.state.as_ref()?, self.session_on_name.as_deref())
    }

    /// The key of the computer the conversation is on, where it isn't this window's own box.
    pub fn session_on(&self) -> Option<&str> {
        self.session_on.as_deref()
    }

    /// The name its model's chip calls the conversation's computer by (none: this one, "here").
    pub fn session_on_name(&self) -> Option<&str> {
        self.session_on_name.as_deref()
    }

    /// The computer a conversation is on, where it isn't this window's own box (`key`; none: the
    /// window's), and the name its model's chip calls it by where it isn't this computer (none:
    /// "here").
    pub fn set_session_on(&mut self, key: Option<String>, name: Option<String>, cx: &mut Context<Self>) {
        if (&self.session_on, &self.session_on_name) != (&key, &name) {
            self.session_on = key;
            self.session_on_name = name;
            cx.notify();
        }
    }

    /// The box's action for a model that can't run here (Sign In, Install, Add Key): your
    /// accounts, where that's done for every computer.
    pub fn take_model_action(&mut self, cx: &mut Context<Self>) {
        if matches!(self.target, Target::Session { .. }) {
            cx.emit(ComposerEvent::Accounts(None));
        }
    }

    /// Opens Accounts at `account` of `side`, on the computer the conversation is on.
    pub(crate) fn show_account(&mut self, side: &str, account: &str, cx: &mut Context<Self>) {
        let computer = self.session_on.clone().unwrap_or_default();
        cx.emit(ComposerEvent::Accounts(Some(crate::rings::Accounts { account: format!("account-{side}-{account}"), computer })));
    }

    /// "Local ⌄" or "Worktree ⌄", for a new conversation in a project: whether it works in the
    /// project's folder or in a worktree of its own, on a branch of its own.
    fn worktree_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.offers_worktree() {
            return None;
        }
        let worktree = self.worktree;
        let trigger = div().debug_selector(|| "worktree-chip".into()).child(
            Button::new("worktree-chip", if worktree { "Worktree" } else { "Local" })
                .disabled(self.client.gate().is_held())
                .ghost()
                .size(ButtonSize::Small)
                .icon(if worktree { IconName::Branch } else { IconName::Folder })
                .tooltip("Where the session works: in the project’s folder, or in a worktree of its own"),
        );
        let this = cx.entity().downgrade();
        Some(
            PopoverMenu::new("worktree-menu", trigger, move |_, cx| {
                let this = this.clone();
                cx.new(|cx| {
                    let (local, apart) = (this.clone(), this.clone());
                    Menu::new(cx)
                        .width(px(280.))
                        .entry(MenuEntry::new("Local").icon(IconName::Folder).detail("Works in the project’s folder").checked(!worktree).on_select(move |_, cx| {
                            local.update(cx, |this, cx| this.set_worktree(false, cx)).ok();
                        }))
                        .entry(MenuEntry::new("Worktree").icon(IconName::Branch).detail("Works in a copy on a branch of its own").checked(worktree).on_select(move |_, cx| {
                            apart.update(cx, |this, cx| this.set_worktree(true, cx)).ok();
                        }))
                })
            })
            .above()
            .centered()
            .into_any_element(),
        )
    }

    /// That question as a card for `dock`, which from now on shows it.
    pub(crate) fn full_access_card(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.full_access_over = true;
        Some(div().flex_none().w_full().pb(space::S2).child(self.full_access_question(cx)?).into_any_element())
    }

    /// Full Access, the first time it's picked on this computer: asked over the box, or over what
    /// takes its place (an ask), where the model card still opens.
    pub fn full_access_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.confirming_full_access {
            return None;
        }
        let c = cx.theme().colors.clone();
        Some(
            div()
                .debug_selector(|| "full-access-question".into())
                .flex()
                .flex_col()
                .gap(space::S2)
                .p(space::S3)
                .mr(space::S1)
                .rounded(radius::CARD - px(4.))
                .bg(c.sunken)
                .border_1()
                .border_color(c.border)
                .child(div().flex().items_center().gap(space::S2).text_ui(TypeSize::Body).medium().text_color(c.text).child(Icon::new(crate::model_picker::approval_icon(&Approval::FullAccess)).size(IconSize::Nav).color(c.warning)).child(format!("Allow Full Access on {}?", self.computer)))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(FULL_ACCESS_CONFIRMATION))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(space::S2)
                        .child(div().debug_selector(|| "full-access-cancel".into()).child(Button::new("full-access-cancel", "Cancel").size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.cancel_full_access(cx)))))
                        .child(div().debug_selector(|| "full-access-allow".into()).child(Button::new("full-access-allow", "Allow Full Access").destructive().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.confirm_full_access(cx))))),
                )
                .into_any_element(),
        )
    }
}

/// A project's folder on the computer it's on: another computer's project is keyed in the lists by
/// its computer and folder (`elsewhere_project`).
fn there(project: &str) -> &str {
    kuvo_box::sessions::project_elsewhere(project).map_or(project, |(_, directory)| directory)
}

/// Which field what's pasted or dropped is named in: the message's, or the reply being written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Writing {
    Message,
    /// The reply being written, by its `Reply::id`.
    Reply(u64),
}

/// The +: the system's file picker, for files to attach (on the row under the box).
pub fn attach_button() -> Button {
    // (The plus is drawn smaller in its square than the row's other marks: a size up evens them.)
    Button::icon_only("attach", IconName::Plus, "Attach Files").ghost().size(ButtonSize::Small).icon_size(IconSize::Large)
}

/// What a read says of a conversation's model.
enum Said {
    Is(Box<ModelState>),
    /// Left out (its box can't say yet), or not read.
    Unsaid(Option<ModelRef>),
}

/// Whether nothing that runs there is what it's on or would start on: the models to sign in to
/// say what it waits for.
fn lacks_a_start(target: &Target, picked: Option<&ModelRef>, offered: &Offered, choose: bool) -> bool {
    match target {
        Target::New(_) | Target::NewBot => match picked {
            Some(picked) => !offered.models.iter().any(|model| model.is(picked)),
            None => offered.starting == Some(None),
        },
        Target::Session { .. } => choose,
        Target::GroupChat { .. } => false,
    }
}

/// The box's confirmed catalog, whether it is complete, and the conversation's model.
fn models_of(client: &BoxClient, target: &Target, picked: Option<&ModelRef>, folder: Option<&str>, refresh: bool, sign_ins: bool) -> (Option<Offered>, bool, Option<Said>) {
    let session = match target { Target::Session { id, .. } => Some(id.as_str()), _ => None };
    let asked = match target {
        Target::New(StartIn::Side(main)) => OfferedFor { wanted: picked, side: Some(main), refresh, sign_ins, ..Default::default() },
        _ => OfferedFor { wanted: picked, folder, session, refresh, sign_ins, side: None },
    };
    let mut offered = client.models_offered(asked).ok();
    let state = match target {
        Target::Session { id, place } => Some(match client.session_models(&[id.as_str()]).ok().and_then(|mut all| all.remove(id)) {
            Some(state) => Said::Is(Box::new(state)),
            None => Said::Unsaid(client.session_model_reference(id, *place).ok().flatten()),
        }),
        Target::New(_) | Target::NewBot | Target::GroupChat { .. } => None,
    };
    let choose = matches!(&state, Some(Said::Is(state)) if state.choose);
    if !sign_ins && client.advertises(kuvo_box::accounts::SIGN_IN_WAITS) && offered.as_ref().is_some_and(|offered| lacks_a_start(target, picked, offered, choose)) {
        offered = client.models_offered(OfferedFor { refresh: false, sign_ins: true, ..asked }).ok().or(offered);
    }
    let said_all = offered.as_ref().is_some_and(Offered::is_whole);
    (offered, said_all, state)
}

/// A name starts at a word boundary and may contain spaces, up to the end of the line.
pub fn mention_query(text: &str) -> Option<(usize, &str)> {
    let starts_word = |at: usize| at == 0 || text[..at].chars().next_back().is_some_and(char::is_whitespace);
    let at = text.rfind('@').filter(|at| starts_word(*at))?;
    let rest = &text[at + 1..];
    (!rest.starts_with(char::is_whitespace) && !rest.contains('\n')).then_some((at, rest))
}

/// What a bot is told first, once it's made ([`Composer::first_message`]).
#[derive(Clone, Debug, PartialEq)]
pub struct First {
    pub draft: Draft,
    pub files: Vec<PathBuf>,
    names: Vec<(PathBuf, String)>,
}

impl First {
    /// Reads its files as `home`, this computer's box, takes them for `client`'s, off the window's
    /// thread. One that can't be read: why.
    pub(crate) fn read_files(&mut self, home: &DeliveryBox, client: &BoxClient, pasted: &Path) -> Result<(), String> {
        self.draft.files = message_files(&self.files, &self.names, home, client, pasted)?;
        Ok(())
    }
}

/// Whether `name` (as "@" put it in) is still in `text`, as a word of its own.
fn mentioned(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        let after = text[at + name.len()..].chars().next();
        after.is_none_or(|c| !c.is_alphanumeric())
    })
}

/// Runs off the window thread before starting a conversation or sending a message.
/// Local paths go as references, so check them here. The existing byte transfer
/// checks pasted pictures and files going to another computer.
fn message_files(paths: &[PathBuf], names: &[(PathBuf, String)], delivery: &DeliveryBox, conversation: &BoxClient, pasted: &Path) -> Result<Vec<File>, String> {
    if conversation.here() {
        for path in paths.iter().filter(|path| !path.starts_with(pasted)) {
            if !path.is_file() || std::fs::File::open(path).is_err() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                return Err(format!("“{name}” couldn’t be read."));
            }
        }
    }
    let files = delivery.files(paths, conversation, &|path| path.starts_with(pasted))?;
    Ok(names::named_files(files, paths, names))
}

/// A `file://` path's escapes decoded.
/// A file a message taken back to edit went with, as its box gives it back, as a file here to
/// attach again: one on this Mac's own box where it is; one sent with its bytes, or kept on another
/// computer's box (read from there), as a copy in the app's own folder, which goes again with its
/// bytes. None for one that can't be read any more.
fn attachable(file: &File, client: &BoxClient, here: bool, folder: &Path) -> Option<PathBuf> {
    let name = file_name(file);
    let bytes = match file.uri.strip_prefix("file://") {
        Some(path) if here => return Some(PathBuf::from(percent_decoded(path))).filter(|path| path.exists()),
        Some(_) => client.file_bytes(&file.uri, kuvo_box::shown_files::FILE_MOST).ok()?.0,
        None => kuvo_box::parts::data_bytes(&file.uri)?,
    };
    crate::pasted::keep_bytes(&bytes, &name, folder, std::time::SystemTime::now()).ok()
}

/// What a file a message went with is called: its name, else its address's last part.
fn file_name(file: &File) -> String {
    file.name.clone().filter(|name| !name.trim().is_empty()).or_else(|| file.uri.strip_prefix("file://").and_then(|path| path.rsplit('/').next()).map(percent_decoded)).unwrap_or_else(|| "attachment".to_owned())
}

fn percent_decoded(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(byte) = path.get(at + 1..at + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            at += 3;
            continue;
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a file is a picture, shown as one while it waits to go.
fn is_picture(path: &Path) -> bool {
    let extension = path.extension().map(|extension| extension.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "bmp" | "tiff")
}

/// `front` put back ahead of what's written since, as one text.
fn ahead_of(front: &str, now: &str) -> String {
    if now.is_empty() {
        front.to_owned()
    } else if front.is_empty() {
        now.to_owned()
    } else if front.ends_with(char::is_whitespace) {
        format!("{front}{now}")
    } else {
        format!("{front} {now}")
    }
}

/// The box you write in (#5269): the conversation's, a side chat's, and the card a sent message
/// is edited in. It holds what you write and what goes with it (quotes, attachments), Send at its
/// right; every other control is on the row under it ([`row`]).
pub fn card(cx: &App) -> gpui::Div {
    let theme = cx.theme();
    let c = &theme.colors;
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(space::S2)
        // (One inset on every side, so an attachment's tile sits as far from the left as from the
        // top: #5384. The field's words start further in, on their own line.)
        .p(space::S2)
        .rounded(radius::CARD)
        .bg(c.surface)
        .border_1()
        .border_color(c.border_strong)
        .shadow(theme.card_shadow())
}

/// Where its field goes in the box.
pub fn field_room(field: impl IntoElement) -> gpui::Div {
    div().pt(space::S1).pr(space::S1).child(field)
}

/// The field's line in the box: the field, then what sends it (Send, or Stop, or Save, with the
/// other ways to send), at the foot of its last line.
pub fn field_line(field: impl IntoElement, send: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    div()
        .debug_selector(|| "composer-field-line".into())
        .flex()
        .items_end()
        .gap(space::S1)
        .child(div().debug_selector(|| "composer-field".into()).flex_1().min_w_0().py(px(6.)).pl(space::S2).child(field))
        .child(div().flex_none().flex().items_center().gap(space::S1).children(send))
}

/// How tall the row under the box is, with the gap over it: what floats over a transcript's foot
/// covers it, so no message shows through behind it.
pub const ROW: gpui::Pixels = px(36.);

/// The row under the box: what goes with the message and where it starts on the left (+, a
/// group's faces, Runs on, Local or Worktree), what works on it on the right (the model and its
/// effort, the mode), and how full its context is last, under Send, where its box says it. With no
/// reading the right side ends the row, no empty slot after it.
pub fn row(left: impl IntoIterator<Item = AnyElement>, right: impl IntoIterator<Item = AnyElement>, status: Option<AnyElement>) -> gpui::Div {
    row_saying(left, Vec::new(), right, status)
}

/// [`row`], with what's wrong said in its free middle after the left side (#5449): one muted
/// line that gives way first, so it adds no height and covers nothing.
pub fn row_saying(left: impl IntoIterator<Item = AnyElement>, notices: Vec<kuvo_ui::Said>, right: impl IntoIterator<Item = AnyElement>, status: Option<AnyElement>) -> gpui::Div {
    let said = (!notices.is_empty()).then(|| kuvo_ui::NoticeSlot::new("conversation-notices", notices).line());
    div()
        .debug_selector(|| "composer-row".into())
        .w_full()
        .h(ROW - px(4.))
        .mt(px(4.))
        .pl(px(6.))
        .pr(px(2.))
        .flex()
        .items_center()
        .gap(space::S1)
        .child(div().flex().flex_none().items_center().gap(space::S1).children(left))
        // (A notice keeps room for its icon, its action and "+N"; only its words give way, and it
        // gives way before the model and mode do: #5494.)
        .child(div().flex_1().min_w_0().overflow_hidden().when(said.is_none(), |d| d.min_w(space::S2)).flex().items_center().pl(space::S1).children(said))
        .child(div().flex().flex_shrink(1.).min_w_0().items_center().justify_end().gap(px(2.)).children(right))
        .children(status)
}

/// What the context ring shows of `context`, and its words on hover. Its full circle is where the
/// conversation is summarized by itself, or its model's window where nothing's set (or it's past
/// the window).
pub struct ContextRing {
    /// 0 to 1: past the full circle it stays full.
    pub share: f32,
    pub near: bool,
    pub words: String,
}

impl ContextRing {
    /// None where its box gives no reading, or no window.
    pub fn of(context: ContextSize) -> Option<Self> {
        let window = context.window.filter(|window| *window > 0)?;
        let set = context.summarize_at.filter(|at| *at > 0).map(|at| at.min(window));
        let full = set.unwrap_or(window);
        let near = crate::work_bars::context_near(&ContextSize { summarize_at: set, ..context });
        let mut words = format!("{} of {}", short_tokens(context.used), short_tokens(full));
        if set.is_some() {
            words.push_str(if near { " · summarizes soon" } else { " · then it’s summarized" });
        }
        if full < window {
            words.push_str(&format!(" · the model holds {}", short_tokens(window)));
        }
        Some(Self { share: (context.used as f64 / full as f64).min(1.) as f32, near, words })
    }
}

/// The status slot, 32 px wide, under Send (#5269): a ring of how full the conversation's context
/// is (its words on hover), whether or not the agent works (the conversation says that). None
/// where its box gives no reading.
pub fn status_slot(context: Option<ContextSize>, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    let ContextRing { share, near, words } = ContextRing::of(context?)?;
    let slot = div().id("composer-status").debug_selector(|| "composer-status".into()).flex_none().w(px(32.)).h(px(28.)).flex().items_center().justify_center();
    let selector = format!("composer-context-{}", (share * 100.).round() as u32);
    Some(
        slot.child(
            div()
                .debug_selector(move || selector)
                .relative()
                .size(px(16.))
                .child(kuvo_ui::small::ring(px(16.), px(2.), share, if near { c.warning } else { c.text_muted }, c.text.opacity(0.12))),
        )
        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx))
        .into_any_element(),
    )
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.item_editor {
            let selector = self.item_selector;
            return div().id(selector).debug_selector(move || selector.into()).w_full().flex().flex_col().gap(space::S2)
                .child(self.field.clone())
                .children(self.note.as_ref().map(|note| kuvo_ui::Notice::said("item-note", if note.warning { kuvo_ui::Tone::Warning } else { kuvo_ui::Tone::Info }, note.text.clone())))
                .when(self.item_attaching, |editor| editor.on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_named(paths.paths().to_vec(), cx))))
                .into_any_element();
        }
        let held = self.client.gate().is_held();
        if self.field_held != held {
            self.field_held = held;
            let placeholder: SharedString = if held {
                "Can’t send until Kuvo is updated.".into()
            } else {
                self.placeholder.clone()
            };
            self.field.update(cx, |field, cx| {
                field.set_placeholder(placeholder);
                field.set_disabled(held, cx);
            });
        }
        // (While the agent works, what Send does: what's written reaches it at its next step.)
        if !held {
            let wanted: SharedString = if self.running && matches!(self.target, Target::Session { .. }) {
                if self.only_queues { WHILE_RUNNING_QUEUES } else { WHILE_RUNNING }.into()
            } else {
                self.placeholder.clone()
            };
            if self.field.read(cx).placeholder_text() != wanted.as_ref() {
                self.field.update(cx, |field, _| field.set_placeholder(wanted));
            }
        }
        // (What's named in the words is what's attached: their names are chips while it is.)
        self.sync_names();
        if std::mem::take(&mut self.focus_field) {
            window.focus(&self.field.focus_handle(cx), cx);
        }
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let text = self.text(cx);
        let empty = text.trim().is_empty() && self.attached.is_empty() && self.quotes.is_empty();
        let offers = self.shown_offers(cx);
        self.list_at = self.list_at.min(offers.len().saturating_sub(1));
        self.follow_suggestion(cx);
        let suggested = self.show_suggestion(cx);
        let stop = self.running && (matches!(self.target, Target::GroupChat { .. })
            || empty && matches!(self.target, Target::Session { .. }));
        let save = self.save_button(empty, cx);
        let send = if let Some(save) = save {
            save
        } else if stop {
            div().debug_selector(|| "composer-stop".into()).child(
                Button::icon_only("stop", IconName::Stop, "Stop").style(kuvo_ui::ButtonStyle::Secondary).pill()
                    // (It goes once pressed: what's typed next still lands in the field.)
                    .keeps_focus().disabled(self.read_only).on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
            ).into_any_element()
        } else {
            let steers = self.running && !empty && matches!(self.target, Target::Session { .. });
            Button::icon_only("send", IconName::ArrowUp, if empty { "Type to send" } else { "Send" })
                .accent()
                .pill()
                .when(steers, |button| {
                    let key = crate::yours::now(cx).general.send_with;
                    let send = key.title();
                    button.tooltip(if self.only_queues {
                        format!("Queue for after this run ({send})")
                    } else {
                        let queue = key.queue_title();
                        format!("Send at the agent’s next step ({send}). Queue for after this run ({queue}).")
                    })
                })
                .loading(self.sending && self.target == Target::NewBot)
                .disabled(empty || self.sending || self.read_only || self.client.gate().is_held())
                .on_click(cx.listener(|this, _, _, cx| this.send(cx)))
                .into_any_element()
        };
        // The list's keys while it shows, and while a mention's suggestions are on their way.
        let waiting = self.mention_pending && mention_query(&text).is_some() && self.list_dismissed.as_deref() != Some(text.as_str());
        let context = if !offers.is_empty() || waiting {
            format!("{CONTEXT} {LIST}")
        } else if suggested {
            format!("{CONTEXT} {}", suggested::CONTEXT)
        } else {
            CONTEXT.to_owned()
        };
        let input = card(cx)
            .children(self.editing_strip(cx))
            .children(self.quote_cards(cx))
            .children(self.attachments(cx))
            .child(field_line(self.field.clone(), self.suggestion_key(suggested, cx).into_iter().chain([send])));
        // Alone (a new conversation's), it says its own notices over itself; in a conversation,
        // its conversation says them with its own, in one slot (#5103).
        // (New Bot has a place for them under it.)
        let notices = (!self.docked && self.target != Target::NewBot).then(|| kuvo_ui::NoticeSlot::new("composer-notices", self.notices())).filter(|slot| !slot.is_empty());
        // (The mention list floats over the box, which doesn't grow while you type "@".)
        let list = (!offers.is_empty()).then(|| div().absolute().left_0().right_0().bottom(gpui::relative(1.)).pb(space::S1_5).child(self.offers_list(&offers, cx)));
        // (Docked, its conversation draws its row under it, saying its notices there.)
        let row = (!self.docked).then(|| self.row(Vec::new(), window, cx));
        let _ = c;
        div()
            .id("composer")
            .key_context(context.as_str())
            // (Tab in the message being written is its own; Shift-Tab goes out of it, and Tab on from its buttons.)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" && !event.keystroke.modifiers.modified() && this.field.focus_handle(cx).is_focused(window) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &CommandEnter, _, cx| {
                // (Where ⌘Return is how you send, it sends as Return would.)
                if crate::yours::now(cx).general.send_with == SendWith::CommandReturn { this.send(cx) } else { this.send_as(SendAs::Queue, cx) }
            }))
            .on_action(cx.listener(|this, _: &QueueWithShift, _, cx| {
                if matches!(this.target, Target::Session { .. }) && crate::yours::now(cx).general.send_with == SendWith::CommandReturn {
                    this.send_as(SendAs::Queue, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ChooseModel, window, cx| {
                this.open_model_picker(window, cx);
            }))
            .on_action(cx.listener(|this, _: &suggested::TakeSuggestion, window, cx| {
                if !this.take_suggestion(window, cx) { cx.propagate() }
            }))
            .on_action(cx.listener(|this, _: &suggested::DismissSuggestion, _, cx| {
                if !this.dismiss_suggestion(cx) { cx.propagate() }
            }))
            .on_action(cx.listener(|this, _: &ListNext, _, cx| this.list_step(1, cx)))
            .on_action(cx.listener(|this, _: &ListPrevious, _, cx| this.list_step(-1, cx)))
            .on_action(cx.listener(|this, _: &ListPick, window, cx| this.list_pick(this.list_at, window, cx)))
            .on_action(cx.listener(|this, _: &ListDismiss, _, cx| {
                this.list_dismissed = Some(this.text(cx));
                cx.notify();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_named(paths.paths().to_vec(), cx)))
            .w_full()
            .flex()
            .flex_col()
            .children(notices.map(|slot| div().w_full().pb(space::S2).child(slot)))
            .children(self.full_access_question(cx).filter(|_| !self.full_access_over).map(|question| div().w_full().pb(space::S2).child(question)))
            .child(div().debug_selector(|| "composer-card".into()).relative().child(input).children(list))
            .children(row)
            .into_any_element()
    }
}

impl Composer {
    /// The row under the box ([`row`]), as this composer has it: drawn by itself, or by its
    /// conversation under what takes the box's place (an agent's question, a subagent that takes
    /// no messages), so the row stays.
    pub fn row(&mut self, notices: Vec<kuvo_ui::Said>, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut left: Vec<AnyElement> = Vec::new();
        if self.read_only {
            // (A conversation that takes no messages: no +, no Runs on, no mode; its model and
            // level are said, not picked, and its context stays.)
            let right: Vec<AnyElement> = self.model_chip(cx).into_iter().collect();
            return row_saying(left, notices, right, status_slot(self.context, cx)).into_any_element();
        }
        // (Nothing to put a file in while a sign-in has the box's place.)
        let boxed = !matches!(self.target, Target::Session { .. }) || self.needed().is_none();
        left.extend(boxed.then(|| div().debug_selector(|| "composer-attach".into()).child(attach_button().disabled(self.client.gate().is_held() || (self.sending && self.target == Target::NewBot)).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))).into_any_element()));
        left.extend(self.runs_on_chip(cx).or_else(|| self.session_runs_on_chip()));
        left.extend(self.worktree_chip(cx));
        let right: Vec<AnyElement> = self.model_chip(cx).into_iter().collect();
        let context = self.context;
        row_saying(left, notices, right, status_slot(context, cx)).into_any_element()
    }

    /// Whether this conversation takes no messages (its box says so): its row then offers nothing
    /// that sends or changes it.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            cx.notify();
        }
    }

    /// Says its notices with its conversation's, in one slot over the queue, instead of over
    /// itself (#5103).
    pub fn set_docked(&mut self, docked: bool, cx: &mut Context<Self>) {
        if self.docked != docked {
            self.docked = docked;
            cx.notify();
        }
    }

    /// Says a warning, and its computer not answering, as they'd come (shots).
    #[cfg(feature = "stand-in")]
    pub fn say(&mut self, warning: Option<&str>, away: Option<&str>, cx: &mut Context<Self>) {
        self.note = warning.map(|text| Note { text: text.to_owned().into(), warning: true });
        self.noted = self.text(cx);
        self.away_line = away.map(str::to_owned);
        self.quiet_line_changed(cx);
    }

    /// How full the conversation's context is, as its box says (the status slot's ring).
    pub fn context(&self) -> Option<ContextSize> {
        self.context
    }

    /// The context as given (tests and shots).
    pub fn take_context(&mut self, context: Option<ContextSize>, cx: &mut Context<Self>) {
        self.context = context;
        cx.notify();
    }

    /// The context as its box answered a change of where it's summarized (Activity's bar): a read
    /// asked before that mustn't put the old limit back.
    pub(crate) fn context_saved(&mut self, context: Option<ContextSize>, cx: &mut Context<Self>) {
        self.context_reads += 1;
        self.take_context_read(Ok(context), cx);
    }

    /// Reads how full the conversation's context is now, as its box says; where that fails, the
    /// last known stays.
    pub fn read_context(&mut self, cx: &mut Context<Self>) {
        let Target::Session { id, place } = self.target.clone() else { return };
        self.context_reads += 1;
        self.deferred_context = None;
        let (read, client) = (self.context_reads, self.client.clone());
        self.display_read(cx, move || client.session_context(&id, place), move |this, said, cx| {
            if this.context_reads == read {
                this.take_context_read(said, cx);
            }
        });
    }

    fn take_context_read(&mut self, said: kuvo_box::Result<Option<ContextSize>>, cx: &mut Context<Self>) {
        if let Ok(context) = said {
            // During a gap in the conversation/model reads, a header can come back before
            // its context window does. Keep the last complete reading until it can say again.
            let incomplete = context.is_none_or(|size| size.window.is_none_or(|window| window == 0));
            if incomplete {
                if self.model_read_pending {
                    // The readiness answer decides if this is a temporary omission;
                    // its request may finish after this one.
                    self.deferred_context = Some(context);
                    return;
                }
                if self.away_line.is_some() || self.model_unread {
                    return;
                }
            }
            self.deferred_context = None;
            self.context = context;
            cx.notify();
        }
    }
}

/// A computer as a sentence starts with it: this one in plain words ("This Mac", "This PC"),
/// another by its name.
fn place_words(described: &str) -> String {
    match described.strip_prefix("this ") {
        Some(kind) => format!("This {kind}"),
        None => described.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_access_confirmation_describes_what_runs_and_when_it_asks() {
        assert!(!FULL_ACCESS_CONFIRMATION.to_lowercase().contains("sandbox"));
        assert!(FULL_ACCESS_CONFIRMATION.contains("runs every command and never asks you"));
    }

    #[test]
    fn the_mention_being_typed_is_read_from_the_end() {
        assert_eq!(mention_query("ask @Rate lim"), Some((4, "Rate lim")));
        assert_eq!(mention_query("@A and @Mi"), Some((7, "Mi")));
        assert!(mention_query("me@example").is_none());
        assert!(mention_query("&Mi").is_none());
        assert!(mention_query("@ then").is_none());
    }

    #[test]
    fn an_agent_picked_is_named_while_its_name_stays() {
        assert!(mentioned("ask @Mira about it", "@Mira"));
        assert!(!mentioned("ask @Miranda", "@Mira"));
        assert!(!mentioned("ask her", "@Mira"));
    }
}
