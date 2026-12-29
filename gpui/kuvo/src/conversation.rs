//! A conversation: its messages in the chat list, newest at the bottom, following a run live and
//! reading earlier messages as you scroll back to them, with the composer under it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub(crate) mod command_output;
mod alone;
mod edit_sent;
mod find;
mod moments;
mod queue_removal;
mod sign_ins;
mod stretch;
pub(crate) use sign_ins::OpenIntegration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Pixels, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::asks::Asks;
use kuvo_box::messages::StopAction;
use kuvo_box::plans::EndedDoes;
use kuvo_box::queue::{Item, ItemDelivery, Queue, Reading, Waiting};
use kuvo_box::follow::{ConversationUpdate, Follow, Followed, Timing};
use kuvo_box::BoxClient;
use kuvo_box::error::Offered;
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, MessageFace, StyledType, Tone, TypeSize, Worker,
    bot::{Look, Material, Shape},
    chat_list::{ChatListState, chat_list},
    menu::{ContextMenuArea, Menu, MenuEntry, PopoverMenu},
    selection::{self, SelectionState},
    stage::{arrives, ease_out, ramp},
    theme::{radius, space},
};

use crate::ask_card::AskCard;
use crate::composer::{Composer, ComposerEvent};
use crate::pictures::{self, Looks, Read};
use kuvo_box::messages::{Content, Message};
use kuvo_box::attachments::{Carried, How};
use kuvo_box::pictures::Picture;
use crate::entries::{self, BotRow, Entry, Fold};
use crate::first_jobs::FirstJobs;
use crate::work_bars::{ActivityRead, WorkBars};

pub(crate) const HIDE_AFTER: std::time::Duration = std::time::Duration::from_secs(3);

// Two passes at the slowest paired read of a large chat, plus one frame.
// This is an upper bound. A ready chat never waits out the budget.
const CATCH_UP_LIMIT: Duration = Duration::from_millis(150);

const QUEUE_ROW_HEIGHT: gpui::Pixels = kuvo_ui::on_box::ROW;

/// Flex gives this just the space left after the message, clip and actions. Never
/// show a fragment of a file name, or too little of a long reason to recognise it.
fn queue_details(file: Option<AnyElement>, reason: Option<AnyElement>) -> impl IntoElement {
    use gpui::{AvailableSpace, canvas, point, size};
    use kuvo_ui::theme::scaled;

    canvas(move |bounds, window, cx| {
        let mut left = bounds.left();
        let mut drawn = Vec::new();
        for (label, gap, is_reason) in [(file, space::S1, false), (reason, space::S2, true)] {
            let Some(mut label) = label else { continue };
            let room = bounds.right() - left - gap;
            if room <= px(0.) { break; }
            let mut extent = label.layout_as_root(size(AvailableSpace::MaxContent, AvailableSpace::MinContent), window, cx);
            if extent.width.ceil() > room {
                if !is_reason || room < scaled(px(120.)) { continue; }
                extent = label.layout_as_root(size(AvailableSpace::Definite(room), AvailableSpace::MinContent), window, cx);
            }
            let x = if is_reason { bounds.right() - extent.width.ceil() } else { left + gap };
            label.prepaint_at(point(x, bounds.top() + ((bounds.size.height - extent.height) / 2.).round()), window, cx);
            left = x + extent.width.ceil();
            drawn.push(label);
        }
        drawn
    }, |_, labels, window, cx| {
        for mut label in labels {
            label.paint(window, cx);
        }
    }).flex_1().min_w_0().h(QUEUE_ROW_HEIGHT)
}

/// How often, at most, a conversation with a command printing is drawn again as it prints.
pub const PRINTING_EVERY: Duration = Duration::from_millis(100);

/// How long its computer goes unheard before its working line says it's being checked.
const CHECKING_AFTER: Duration = Duration::from_secs(1);

/// The bot whose chat it is, as the bots' list has it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Whose {
    /// None until its computer says.
    pub look: Option<kuvo_box::areas::Look>,
    pub name: String,
    /// What it does, in a few words.
    pub job: String,
}

#[derive(Clone)]
struct QueueDrag {
    owner: gpui::EntityId,
    item: String,
    words: String,
    action: SharedString,
    /// Whether its action steers (drawn with Steer's mark).
    steers: bool,
}

struct QueueDragPreview {
    drag: QueueDrag,
    row: gpui::Bounds<gpui::Pixels>,
    pointer_offset_x: gpui::Pixels,
}

impl Render for QueueDragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let c = &theme.colors;
        // GPUI places the preview at the pointer minus its initial grab offset.
        let left = self.row.left() - (window.mouse_position().x - self.pointer_offset_x);
        div().debug_selector(|| "queue-drag-preview".into())
            .relative().left(left).top(px(-3.)).w(self.row.size.width).h(QUEUE_ROW_HEIGHT)
            .flex().items_center().gap(space::S2).px(space::S2)
            .rounded(radius::NAV).bg(c.elevated).shadow(theme.card_shadow())
            .child(Icon::new(IconName::QueuedMessage).size(IconSize::Nav).color(c.text_faint))
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(self.drag.words.clone()))
            .child(Button::new("drag-queue-action", self.drag.action.clone()).ghost().quiet().size(ButtonSize::Small)
                .when(self.drag.steers, |button| button.icon(IconName::Steer).icon_size(IconSize::Nav)))
            .child(Button::icon_only("drag-queue-remove", IconName::Trash, "Remove").ghost().quiet()
                .size(ButtonSize::Small).icon_size(IconSize::Nav))
            .child(Button::icon_only("drag-queue-more", IconName::More, "More actions").ghost().quiet()
                .size(ButtonSize::Small).icon_size(IconSize::Nav))
    }
}

#[derive(Clone, PartialEq)]
struct QueueMove {
    item: String,
    anchor: String,
    before: bool,
}

/// What an imported bot still needs, drawn as one quiet line above its chat composer until done
/// or dismissed (draft 07).
pub struct ImportReminderBar {
    pub reminder: kuvo_box::bot_import::Reminder,
    /// Whether the bot's computer can give it a key from its Vault (`vault.run`): where it can't,
    /// each key is said instead of offered, with `computer` (as a sentence says it) to update.
    pub keys_usable: bool,
    pub computer: String,
    pub on_key: Rc<dyn Fn(kuvo_box::bot_import::Need, &mut Window, &mut App)>,
    pub on_dismiss: Rc<dyn Fn(String, &mut Window, &mut App)>,
}

/// What's wrong, said over the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Reading it failed; it's tried again. Its words, and what the box offers to do about it
    /// (Try Again, for its coding agents down: PROTOCOL.md, "The coding agents' state").
    Failed(String, Option<Offered>),
    /// It isn't on the box (any more).
    Gone(String),
}

/// Add SSH Key, asked over a conversation whose project is waiting for one: the Vault opens.
pub struct OpenVault;

impl gpui::EventEmitter<OpenVault> for ConversationView {}

/// What the record of an answered card made.
pub struct OpenMade(pub crate::proposal::Opens);

impl gpui::EventEmitter<OpenMade> for ConversationView {}

/// A change of a bot's job, as its conversation knows it.
#[derive(Clone, PartialEq)]
pub struct JobChange {
    pub record: kuvo_box::asks::ProposalRecord,
    pub can_undo: bool,
    /// Why it can't be undone any more.
    pub past: Option<String>,
    pub pressed: bool,
    pub failed: Option<String>,
}

/// One of yours on its way down to its place.
struct Flight {
    id: String,
    /// Where on the window it leaves.
    from: Pixels,
    since: std::time::Instant,
}

impl Flight {
    /// How long it takes, from a moment after the press.
    const FROM: f32 = 0.04;
    const TAKES: f32 = 0.5;

    /// How far it is.
    fn p(&self, cx: &App) -> f32 {
        let t = cx.background_executor().now().saturating_duration_since(self.since).as_secs_f32();
        ease_out(ramp(t, Self::FROM, Self::TAKES))
    }

    /// Its `row`, where it is by now.
    fn drawn(&self, row: AnyElement, cx: &App) -> AnyElement {
        let p = self.p(cx);
        arrives(self.from, px(-60.), p, div().opacity(ramp(p, 0.1, 0.5)).child(row)).into_any_element()
    }
}

/// A folded tool can move from the working line to its turn's count.
enum PictureOwner {
    Row(String),
    Step(String),
}

struct PictureRead {
    owner: PictureOwner,
    source: kuvo_box::pictures::Source,
    _task: Task<()>,
}

/// Only the newest answer from each resumed subscription is needed.
/// Activity holds its answer in WorkBars, shared with the title bar.
struct CatchUp {
    after: Reading,
    still_live: bool,
    transcript: Option<kuvo_box::Conversation>,
    queue: Option<(Queue, Reading)>,
    _unavailable: Task<()>,
    _limit: Task<()>,
}

impl CatchUp {
    fn ready(&self) -> bool {
        self.queue.as_ref().is_some_and(|(queue, _)| queue.complete != Some(false))
            && (self.still_live || self.transcript.as_ref().is_some_and(|chat| chat.page_read > Some(self.after)))
    }
}

pub struct ConversationView {
    session: String,
    /// Whether its box has answered yet.
    read: bool,
    /// The visible page still needs confirmation from its computer.
    cached: bool,
    /// The way back to messages before those shown, while there may be some.
    earlier: Option<String>,
    /// How often its box's models were heard to change, as last seen: the composer reads the
    /// conversation's model again as it goes up.
    models_changed: Option<u64>,
    entries: Vec<Entry>,
    // Transcript receipts include invisible wakes and exclude letters drawn only from the queue.
    received: HashSet<String>,
    chat_references: crate::queue::chat_references::ChatReferences,
    /// The row under the pointer: its reply shows its time, Copy and Quote at its end.
    hovered_row: Option<String>,
    /// Each row's revision: a row is drawn again only once it's changed.
    revisions: Vec<u64>,
    list: ChatListState,
    problem: Option<Problem>,
    /// The turn's end whose agent was sent back to its normal version, or why it couldn't be.
    went_back: Option<(String, Result<(), String>)>,
    /// Its computer isn't answering: what's shown is the last copy this computer's box kept.
    away: Option<kuvo_box::messages::Away>,
    /// The same switch the card is showing. Never changes the actual away or delivery state.
    switch: Option<(String, kuvo_box::update_menu::Switch)>,
    /// A standalone conversation has only its page. With a computer list the window
    /// can supersede even that page's update flag (e.g. a rollback or removal).
    switch_managed: bool,
    connection_lost: bool,
    /// The one timer redrawing the away line when its words next change: replaced or dropped as
    /// the line changes or goes away.
    away_tick: Option<Task<()>>,
    /// Its rented computer being woken, as its box says it where the user opened it (#5065).
    wake: Option<kuvo_box::messages::RentalWake>,
    /// The same, as drawn over its composer and its panel's Files, file and terminal tabs.
    waking: Entity<crate::waking::Waking>,
    /// Its project being put on the computer it runs on, as its box says it.
    project_place: Entity<crate::project_place::ProjectPlace>,
    /// Its trips to another computer and home, said over its message box (none: it takes none).
    moves: Option<(Entity<crate::moves::MovesView>, Subscription)>,
    /// Your rented computers, by key, as your computers' list says them: one whose plan ended
    /// says so over its conversations.
    rentals: Vec<(String, kuvo_box::plans::Rental)>,
    /// Resubscribe, on a rented computer whose plan ended: brings back that sandbox, by its id, as
    /// its own page's Resubscribe does.
    bring_back: Option<Rc<dyn Fn(EndedDoes, &str, &mut Window, &mut App)>>,
    /// The box's Try Again under way (its coding agents started again).
    taking_action: bool,
    earlier_failed: Option<String>,
    /// The stretch shown, once the reader's far back, and a message being gone to.
    back: Option<stretch::Back>,
    going: Option<stretch::Going>,
    going_failed: Option<String>,
    wanted: stretch::Wanted,
    /// The messages the rows shown are of, oldest first, and the newest that's done.
    message_ids: Vec<String>,
    settled: Option<(String, u64)>,
    /// The way back already asked for, so it's asked once.
    asked_earlier: Rc<RefCell<Option<String>>>,
    /// Thinking blocks and tool steps opened, outputs shown whole, and message lines opened.
    open: HashSet<Fold>,
    outputs: command_output::Outputs,
    /// The questions of its sessions still waiting on it, opened for them until they're answered
    /// ([`ConversationView::keep_asks_open`]).
    waiting_asks: Rc<HashSet<Fold>>,
    /// Which bot rows had a footer and what followed them when last measured.
    stood: Vec<(String, bool, entries::Next)>,
    /// Its composer, which the workspace keeps (with its draft) while you're elsewhere.
    composer: Entity<Composer>,
    /// What it waits on you for, in the composer's place while anything does.
    asks: Entity<AskCard>,
    /// The activity control in the header.
    bars: Entity<WorkBars>,
    /// A subagent that takes no messages, as its box says: why, and the conversation that started
    /// it (its id and title), in the composer's place.
    refuses: Option<Refuses>,
    /// Chief's guide, as his box says it; none for any other conversation.
    chief: Option<crate::chief::Shown>,
    /// What Chief asks first, in his greeting's place.
    first_jobs: Option<Entity<FirstJobs>>,
    flight: Option<Flight>,
    follow: Option<Rc<Follow<ConversationUpdate>>>,
    _follow_task: Option<Task<()>>,
    _asks_follow: Option<Follow<Followed<Asks>>>,
    _asks_task: Option<Task<()>>,
    /// What waits its turn, as the box orders it, over the composer.
    queue: Queue,
    waiting: Waiting,
    confirmation: Option<Task<()>>,
    catch_up: Option<CatchUp>,
    queue_failed: Option<String>,
    queue_removals: HashSet<String>,
    queue_removal_folder: Option<PathBuf>,
    queue_scroll: gpui::ScrollHandle,
    /// What's said over what waits while it's held at a usage limit (#5631): its own view, so its
    /// countdown is drawn again alone.
    limit_header: Entity<crate::limit_header::LimitHeader>,
    queue_drag: Option<QueueMove>,
    queue_move_pending: Option<QueueMove>,
    queue_dragging: Option<String>,
    queue_drag_motion: u64,
    /// The proposal turned down that's being opened again, and why one couldn't be.
    reopening: Option<String>,
    reopen_failed: Rc<HashMap<String, String>>,
    /// What its agents did at once that can be taken back, as its box says it.
    undos: Rc<HashMap<String, kuvo_box::asks::TakesBack>>,
    made_bots: Rc<HashMap<String, Option<kuvo_box::bots::First>>>,
    /// Why what it asks couldn't be read (what was shown stays meanwhile).
    asks_failed: Option<String>,
    /// Whether the card had the composer's place (and the keyboard with it) last it was drawn.
    beside: crate::ask_card::Beside,
    /// The whole conversation's, so the card can tell the keyboard is somewhere in it.
    focus: FocusHandle,
    /// What stands in the composer's place, and whether the composer was there as last drawn.
    in_place: FocusHandle,
    had_composer: bool,
    /// What's selected in its messages, and the keyboard for it (⌘C, ⌘A) once you select there.
    selection: SelectionState,
    search: Option<find::Search>,
    transcript: FocusHandle,
    /// The row whose Copy was just used (it shows a check for a moment), and how many times Copy
    /// has been used, so only the last one's timer takes the check away.
    copied: Option<(String, u64)>,
    client: BoxClient,
    /// This computer's box, which it's read through (another computer's included).
    nearest: BoxClient,
    /// The user opened it, and it hasn't been read since ([`Self::opened_by_user`]).
    asked_for: bool,
    live: bool,
    hide: Option<Task<()>>,
    paused: bool,
    _queue_task: Option<Task<()>>,
    _queue_follow: Option<Follow<Followed<Queue>>>,
    tasks: Vec<Task<()>>,
    /// Yours on its way, drawn again as the composer says it changed.
    _outgoing: Subscription,
    /// Its sessions asking, as its Activity hears them: their questions kept open.
    _asking: Option<Subscription>,
    /// The tiles of the files its messages carry, which arrive after their rows.
    _tiles: Option<Subscription>,
    /// Its waking line, drawn again as it changes (Try Again under way).
    _waking: Option<Subscription>,
    /// Its project's lines and cards, drawn again as they change; Add SSH Key, to the Vault.
    _project_place: Vec<Subscription>,
    _drawn_from: Vec<Subscription>,
    /// Whether a run is under way, as its box last said: one of yours its box took waits for the
    /// agent's next step meanwhile.
    running: bool,
    /// The run is one the bot is at by itself: nobody waits for what it says. Its line is
    /// a quiet one then, that says why it works, until something of yours is on its way.
    alone: alone::Alone,
    /// The bot whose conversation it is, by its look (none: a session's, drawn as its model's
    /// provider), and its computer's name: what its working line is drawn as and names.
    bot: Option<Whose>,
    computer_name: Option<String>,
    /// While its computer can't be heard as a turn runs: the wait before its line says so, then
    /// that it does.
    unheard: Option<Task<()>>,
    checking: bool,
    working_room: entries::WorkingRoom,
    stage: kuvo_ui::LineStage,
    moments: moments::Moments,
    /// Whether a command under way is printing, as its box last said: it's drawn again at most
    /// once every [`PRINTING_EVERY`] meanwhile.
    printing: bool,
    /// Its pictures as read, by their ids (each read once).
    pictures: HashMap<String, Read>,
    /// Measurements of pictures on unloaded pages. No files or pixels.
    picture_sizes: HashMap<String, (u32, u32)>,
    /// Where each picture was read from: one whose place changes (yours on its way, read from this
    /// Mac, then its box's copy) is read again from there.
    read_from: HashMap<String, PictureRead>,
    /// Each row's pictures, found as it changed (its revision, and which of its steps were open),
    /// not at each drawing: finding them copies what a message carries.
    row_pictures: HashMap<String, (u64, Vec<(String, usize)>, Vec<Picture>)>,
    /// The pictures of yours sent from here whose copy came without them, by message: drawn from
    /// here until it has them.
    sent_pictures: HashMap<String, Vec<Picture>>,
    /// The picture opened in the unified Stage viewer, by its id.
    viewing: Option<String>,
    /// The conversation's computer key, attached to `ShownFile`s before remote open.
    computer_key: Option<String>,
    /// Previews a shown text file in the workspace side panel.
    preview_file: Option<Rc<dyn Fn(&str, &mut Window, &mut App)>>,
    /// Opens the folder's changes in the side panel (a step's lines added and removed).
    show_changes: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    /// Opens what an agent showed in the side panel (`show_in_panel`, #5162), and the calls
    /// already opened or passed over (none before the first read).
    show_in_panel: Option<Rc<dyn Fn(&kuvo_box::shown_files::PanelShow, &mut App)>>,
    show_job: Option<Rc<dyn Fn(&str, &mut App)>>,
    /// Asks about what's selected in a new side chat (Ask in Side Chat), where the window offers it.
    ask_aside: Option<Rc<dyn Fn(String, &mut Window, &mut App)>>,
    /// Quote over a selection, and its reply box.
    quoting: crate::quote_reply::Quoting,
    panel_shows: Option<HashSet<String>>,
    /// Each row's extracted `kuvo_show_file` calls, cached by row revision.
    row_shown_files: HashMap<String, (u64, Vec<kuvo_box::shown_files::ShownFile>)>,
    /// Metadata fetched via `BoxClient::file_info` for non-picture shown files, by `ShownFile::id`.
    shown_info: HashMap<String, crate::shown_files::InfoRead>,
    /// Live state of opening a shown file via `open_shown::open_shown_file`, by `ShownFile::id`.
    shown_open: HashMap<String, crate::shown_files::OpenState>,
    /// Fixed clock for shots and tests (none: system clock).
    now: Option<f64>,
    /// The conversation owner's key, distinct from the window's computer for a peer session.
    edit_computer: Option<String>,
    /// Each integration's latest failed call, for checking its sign-in while shown.
    failed_integrations: HashMap<String, String>,
    /// Your message being edited, in a card in its place.
    edit_sent: Option<edit_sent::EditSent>,
    /// The keyboard's place in a card that went: given back to the composer as it's next drawn.
    edit_sent_keys: edit_sent::Keys,
    /// What an imported bot still needs (one quiet line above its composer).
    import_reminder: Option<ImportReminderBar>,
}

/// The conversation's keys: an edited message's ⌘Return.
pub fn bind_keys(cx: &mut App) {
    edit_sent::bind_keys(cx);
    cx.bind_keys([gpui::KeyBinding::new("cmd-f", find::Find, Some("ConversationPage"))]);
}

impl Focusable for ConversationView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.has_composer(cx) { self.composer.focus_handle(cx) } else { self.focus.clone() }
    }
}

impl ConversationView {
    /// The box this conversation is read from and sent to: its computer's.
    pub fn client(&self) -> &BoxClient {
        &self.client
    }

    /// A conversation of `client`'s box, followed through `nearest`. Otherwise it shows what
    /// it's handed ([`ConversationView::take`]), for tests and shots.
    pub fn new(client: BoxClient, nearest: &BoxClient, computer: Option<&str>, session: String, composer: Entity<Composer>, live: bool, cx: &mut Context<Self>) -> ConversationView {
        // (Its notices are said with the conversation's, in one slot: #5103.)
        composer.update(cx, |composer, cx| composer.set_docked(true, cx));
        // (↑ in its composer steps back through yours, as it has them now.)
        let this = cx.weak_entity();
        let further = this.clone();
        composer.update(cx, |composer, _| {
            composer.set_history(crate::composer::history::Sent {
                read: Rc::new(move |cx| this.upgrade().map(|view| view.read(cx).sent_before()).unwrap_or_default()),
                more: Rc::new(move |cx| {
                    if let Some(view) = further.upgrade() {
                        view.read(cx).ask_before_newest();
                    }
                }),
            })
        });
        let outgoing = cx.subscribe(&composer, |this: &mut ConversationView, _, event: &ComposerEvent, cx| {
            if matches!(event, ComposerEvent::Submitted) {
                this.show_newest(cx);
                cx.notify();
            } else if matches!(event, ComposerEvent::Outgoing) {
                this.show_outgoing(cx);
            } else if matches!(event, ComposerEvent::Resume) {
                this.resume_queue(cx);
            } else if matches!(event, ComposerEvent::StopRequested) {
                this.act_stopped(cx);
            }
        });
        // A newly opened view can reuse a composer with drafts still waiting.
        let known: Vec<_> = composer.read(cx).outgoing().iter()
            .filter(|out| !out.arrived)
            .filter_map(|out| out.at_box.as_deref().cloned()).collect();
        let mut view = ConversationView {
            session: session.clone(),
            read: false,
            cached: false,
            earlier: None,
            // (From the box's first word: a change heard before the first update counts too.)
            models_changed: Some(0),
            entries: Vec::new(),
            received: HashSet::new(),
            chat_references: Default::default(),
            hovered_row: None,
            revisions: Vec::new(),
            list: ChatListState::new(0, cx),
            problem: None,
            went_back: None,
            away: None,
            switch: None,
            switch_managed: false,
            connection_lost: false,
            away_tick: None,
            wake: None,
            waking: crate::waking::new(nearest.clone(), cx),
            project_place: crate::project_place::new(nearest.clone(), live, cx),
            moves: None,
            rentals: Vec::new(),
            bring_back: None,
            taking_action: false,
            earlier_failed: None,
            back: None,
            going: None,
            going_failed: None,
            wanted: Default::default(),
            message_ids: Vec::new(),
            settled: None,
            asked_earlier: Rc::default(),
            open: HashSet::new(),
            outputs: command_output::Outputs::default(),
            waiting_asks: Rc::default(),
            stood: Vec::new(),
            asks: cx.new(|cx| AskCard::new(client.clone(), session.clone(), computer, cx)),
            bars: cx.new(|cx| WorkBars::new(client.clone(), nearest.clone(), session.clone(), live, cx)),
            composer,
            refuses: None,
            chief: None,
            first_jobs: None,
            flight: None,
            follow: None,
            _follow_task: None,
            _asks_follow: None,
            _asks_task: None,
            queue: Queue { items: (!known.is_empty()).then_some(known), ..Queue::default() },
            waiting: Waiting::default(),
            confirmation: None,
            catch_up: None,
            queue_failed: None,
            queue_removals: HashSet::new(),
            queue_removal_folder: None,
            queue_scroll: gpui::ScrollHandle::new(),
            limit_header: {
                let view = cx.entity().downgrade();
                cx.new(|_| crate::limit_header::LimitHeader::new(Rc::new(move |_, cx| {
                    let _ = view.update(cx, |this, cx| this.resume_queue(cx));
                })))
            },
            queue_drag: None,
            queue_move_pending: None,
            queue_dragging: None,
            queue_drag_motion: 0,
            reopening: None,
            reopen_failed: Rc::default(),
            undos: Rc::default(),
            made_bots: Rc::default(),
            asks_failed: None,
            beside: Default::default(),
            focus: cx.focus_handle(),
            in_place: cx.focus_handle(),
            had_composer: true,
            selection: SelectionState::new(),
            search: None,
            transcript: cx.focus_handle(),
            copied: None,
            client: client.clone(),
            nearest: nearest.clone(),
            asked_for: false,
            live,
            hide: None,
            paused: false,
            _queue_task: None,
            _queue_follow: None,
            tasks: Vec::new(),
            _outgoing: outgoing,
            _asking: None,
            _tiles: None,
            running: false,
            printing: false,
            pictures: HashMap::new(),
            picture_sizes: HashMap::new(),
            read_from: HashMap::new(),
            row_pictures: HashMap::new(),
            sent_pictures: HashMap::new(),
            viewing: None,
            computer_key: None,
            preview_file: None,
            show_changes: None,
            show_in_panel: None,
            show_job: None,
            ask_aside: None,
            quoting: Default::default(),
            panel_shows: None,
            row_shown_files: HashMap::new(),
            shown_info: HashMap::new(),
            shown_open: HashMap::new(),
            now: None,
            edit_computer: computer.map(str::to_owned),
            bot: None,
            computer_name: None,
            unheard: None,
            checking: false,
            working_room: Default::default(),
            stage: kuvo_ui::LineStage::new(cx),
            moments: Default::default(),
            alone: Default::default(),
            failed_integrations: HashMap::new(),
            edit_sent: None,
            edit_sent_keys: None,
            import_reminder: None,
            _waking: None,
            _project_place: Vec::new(),
            _drawn_from: Vec::new(),
        };
        // (Drawn again only as something of its own changes: what it says of these is its own too.)
        view._drawn_from = vec![
            cx.observe(&view.composer, |this, _, cx| {
                this.follow_project(cx);
                this.act_written(cx);
                cx.notify();
            }),
            cx.observe(&view.asks, |_, _, cx| cx.notify()),
            cx.observe(&view.limit_header, |_, _, cx| cx.notify()),
            cx.observe_global::<crate::yours::Store>(|_, cx| cx.notify()),
        ];
        view._waking = Some(cx.observe(&view.waking, |_, _, cx| cx.notify()));
        view._project_place = vec![
            cx.observe(&view.project_place, |_, _, cx| cx.notify()),
            cx.subscribe(&view.project_place, |_, _, _: &crate::project_place::AddKey, cx| cx.emit(OpenVault)),
        ];
        let previews = view.composer.read(cx).previews().clone();
        view._tiles = Some(cx.observe(&previews, |this: &mut ConversationView, _, cx| this.sent_tiles_changed(cx)));
        view._asking = Some(cx.observe(&view.bars, |this: &mut ConversationView, _, cx| {
            this.finish_catch_up(false, cx);
            this.keep_asks_open(cx);
        }));
        if live {
            // (Another computer's through this computer's box, which keeps its last copy for while
            // that computer's away.)
            view.follow_messages(cx);
            view.follow_details(cx);
        }
        view
    }

    /// A quick switch of pages leaves every feed in place. Once hidden, keep
    /// what was drawn, the list position and the reader's own revision.
    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !self.live { return; }
        if visible {
            self.hide = None;
            if std::mem::take(&mut self.paused) {
                let (send, failed) = async_channel::bounded(1);
                let local = self.nearest.line();
                let owner = self.client.line();
                if !std::sync::Arc::ptr_eq(&local, &owner) {
                    owner.on_opening_failure(send.clone());
                }
                local.on_opening_failure(send.clone());
                let after = Reading::start();
                let limit = cx.background_executor().timer(CATCH_UP_LIMIT);
                let still_live = self.follow.as_ref().is_some_and(|follow| {
                    if follow.updates().is_closed() {
                        let _ = send.try_send(());
                    }
                    follow.resume(send)
                });
                self.catch_up = Some(CatchUp {
                    after, still_live, transcript: None, queue: None,
                    _limit: cx.spawn(async move |this, cx| {
                        limit.await;
                        let _ = this.update(cx, |this, cx| this.finish_catch_up(true, cx));
                    }),
                    _unavailable: cx.spawn(async move |this, cx| {
                        if failed.recv().await.is_ok() {
                            let _ = this.update(cx, |this, cx| this.finish_catch_up(true, cx));
                        }
                    }),
                });
                self.bars.update(cx, |bars, cx| bars.resume_background(cx));
                self.follow_details(cx);
            } else {
                self.follow_outputs(cx);
            }
        } else if !self.paused && self.hide.is_none() {
            self.outputs.clear(&mut self.entries);
            let wait = cx.background_executor().timer(HIDE_AFTER);
            self.hide = Some(cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |this, cx| {
                    this.paused = true;
                    this.catch_up = None;
                    this.confirmation = None;
                    if let Some(follow) = &this.follow { follow.set_visible(false); }
                    this.stop_details();
                    this.composer.update(cx, |composer, cx| composer.set_shown(false, cx));
                    this.bars.update(cx, |bars, _| bars.pause_background());
                }).ok();
            }));
        }
    }

    fn stop_details(&mut self) {
        self.outputs.clear(&mut self.entries);
        self._queue_follow = None;
        self._queue_task = None;
        self._asks_follow = None;
        self._asks_task = None;
    }

    fn follow_details(&mut self, cx: &mut Context<Self>) {
        self.follow_outputs(cx);
        self.follow_project(cx);
        // What it asks, as the box words it, now and as it changes.
        let asks = self.edit_computer.as_deref().map_or_else(|| self.client.follow_asks(&self.session), |computer| self.nearest.follow_peer_asks(&self.session, computer));
        let updates = asks.updates().clone();
        self._asks_follow = Some(asks);
        // What waits its turn, now and as it changes.
        let queue = self.composer.read(cx).delivery_box().follow_queue(&self.session);
        let queued = queue.updates().clone();
        self._queue_follow = Some(queue);
        self._queue_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = queued.recv().await {
                let taken = match update {
                    Followed::Now(queue) => this.update(cx, |this, cx| this.take_queue(queue, cx)),
                    // What it said last stays, saying it couldn't be read now.
                    // (Not for the coding agents' state: the line over the composer says it.)
                    Followed::Failed(error) => this.update(cx, |this, cx| {
                        this.finish_catch_up(true, cx);
                        if about_agents(&error) { return; }
                        this.queue_failed = Some(format!("The queue couldn’t be read: {error}"));
                        cx.notify();
                    }),
                };
                if taken.is_err() {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| this.finish_catch_up(true, cx));
        }));
        self._asks_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let taken = match update {
                    Followed::Now(asks) => this.update(cx, |this, cx| this.take_asks(asks, cx)),
                    Followed::Failed(error) if about_agents(&error) => Ok(()),
                    Followed::Failed(error) => this.update(cx, |this, cx| {
                        this.asks_failed = Some(format!("What it asks you couldn’t be read: {error}"));
                        cx.notify();
                    }),
                };
                if taken.is_err() {
                    break;
                }
            }
        }));
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// This computer's box, which it's read through.
    pub fn nearest(&self) -> &BoxClient {
        &self.nearest
    }

    /// Its computer not answering, as its box says it: what's shown is its last copy.
    pub fn away(&self) -> Option<&kuvo_box::messages::Away> {
        self.away.as_ref()
    }

    /// Your rented computers, as your computers' list says them (`computers[].sandbox`).
    pub fn set_rentals(&mut self, rentals: Vec<(String, kuvo_box::plans::Rental)>, cx: &mut Context<Self>) {
        if self.rentals != rentals {
            self.rentals = rentals;
            cx.notify();
        }
    }

    pub fn set_bring_back(&mut self, bring_back: Rc<dyn Fn(EndedDoes, &str, &mut Window, &mut App)>) {
        self.bring_back = Some(bring_back);
    }

    /// The rented computer it's on, where that one's plan ended: its banner.
    fn ended(&self) -> Option<(&str, &kuvo_box::plans::Rental, &kuvo_box::plans::Banner)> {
        let key = self.away.as_ref()?.computer.id.as_str();
        self.rentals.iter().find(|(listed, _)| listed == key).and_then(|(key, rental)| Some((key.as_str(), rental, rental.banner.as_ref()?)))
    }

    /// Its rented computer being woken, as its box says it (tests and shots).
    pub fn wake(&self) -> Option<&kuvo_box::messages::RentalWake> {
        self.wake.as_ref()
    }

    /// Its rented computer being woken, as drawn over it and its panel's tabs.
    pub fn waking(&self) -> &Entity<crate::waking::Waking> {
        &self.waking
    }

    pub(crate) fn update_copy(&self) -> kuvo_box::update_menu::ConversationCopy {
        use kuvo_box::update_menu::ConversationCopy;
        if self.wake.is_some() || self.away.as_ref().is_some_and(|a| a.standby) || self.problem.is_some() && !self.connection_lost {
            ConversationCopy::None
        } else if self.away.as_ref().is_some_and(|a| a.updating) {
            ConversationCopy::Updating
        } else if self.cached {
            ConversationCopy::Waiting
        } else {
            ConversationCopy::None
        }
    }

    pub(crate) fn show_switch(&mut self, switch: Option<(String, kuvo_box::update_menu::Switch)>, managed: bool, cx: &mut Context<Self>) {
        if self.switch != switch || self.switch_managed != managed {
            self.switch = switch;
            self.switch_managed = managed;
            self.show_away_line(cx);
            cx.notify();
        }
    }

    fn interrupted(&self) -> bool {
        self.cached && self.switch.is_some() && self.wake.is_none() && !self.away.as_ref().is_some_and(|a| a.standby)
    }

    /// The quiet line while its computer isn't answering: it's updating, or since when it was seen,
    /// and when its words next change without a new read. A rented computer on standby or being
    /// woken has none: it isn't away, and its waking is said in its box's words instead.
    fn away_line(&self, now: f64) -> Option<(String, Option<f64>)> {
        if self.wake.is_some() {
            return None;
        }
        let away = self.away.as_ref().filter(|away| !away.standby);
        let switch = self.switch.as_ref().filter(|_| self.interrupted());
        let name = away.map(|a| &a.computer.name).or_else(|| switch.map(|(name, _)| name))?;
        let until = switch.map(|(_, gap)| gap.until());
        Some(if until.map_or_else(|| !self.switch_managed && away.is_some_and(|a| a.updating), |until| now < until) {
            // A last switch that took seconds isn't a minute-long estimate or a deadline.
            match away.and_then(|a| a.back_at) {
                Some(back) if back - now > 60_000. => {
                    let time = crate::time::relative(back, now, crate::time::Direction::Future);
                    let next = time.changes_at.map(|at| at as f64).unwrap_or(back).min(back - 60_000.);
                    (format!("{name} is updating · back in about {}", time.short), Some(until.map_or(next, |end| end.min(next))))
                }
                _ => (format!("{name} is updating"), until),
            }
        } else {
            match away.and_then(|a| a.last_seen).filter(|_| switch.is_none()) {
                Some(seen) => {
                    let time = crate::time::relative(seen, now, crate::time::Direction::Past);
                    (format!("{name} isn’t answering · seen {}", time.short), time.changes_at.map(|at| at as f64))
                }
                None => (format!("{name} isn’t answering"), None),
            }
        })
    }

    /// Shows the away line in the composer, and keeps one timer for when its words next change.
    fn show_away_line(&mut self, cx: &mut Context<Self>) {
        let now = self.now();
        let (line, changes_at) = match self.away_line(now) {
            Some((line, changes_at)) => (Some(line), changes_at),
            None => (None, None),
        };
        self.composer.update(cx, |composer, cx| composer.take_away_line(line, cx));
        self.away_tick = changes_at.map(|until| {
            cx.spawn(async move |this, cx| {
                let wait = Duration::from_millis((until - now).max(0.).ceil() as u64);
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| {
                    if let Some(fixed) = this.now.as_mut() {
                        *fixed = fixed.max(until);
                    }
                    this.show_away_line(cx);
                    cx.notify();
                })
                .ok();
            })
        });
    }

    pub fn set_now(&mut self, now: f64, cx: &mut Context<Self>) {
        self.now = Some(now);
        self.bars.update(cx, |bars, _| bars.set_now(now));
        self.show_away_line(cx);
    }

    fn now(&self) -> f64 {
        self.now.unwrap_or_else(crate::time::now_ms)
    }

    pub fn set_computer_key(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.computer_key = key;
        self.queue_removal_folder = cx.try_global::<crate::yours::Store>()
            .and_then(|store| store.path()?.parent())
            .map(|desktop| {
                let computer = self.computer_key.as_ref().map_or_else(|| "local".into(), |key| format!("computer-{}", kuvo_box::paths::segment(key)));
                desktop.join("queue-removals").join(computer).join(format!("session-{}", kuvo_box::paths::segment(&self.session)))
            });
        if let Some(folder) = &self.queue_removal_folder {
            match queue_removal::Pending::recover(folder) {
                Ok(work) => work.into_iter().for_each(|pending| self.run_queue_removal(pending, cx)),
                Err(error) => self.queue_failed = Some(format!("It couldn’t read the pending queue removals: {error}")),
            }
        }
    }

    pub fn set_show_changes(&mut self, show: Rc<dyn Fn(&mut Window, &mut App)>) {
        self.show_changes = Some(show);
    }

    pub fn set_preview_file(&mut self, preview: Rc<dyn Fn(&str, &mut Window, &mut App)>) {
        self.preview_file = Some(preview);
    }

    /// How Ask in Side Chat reaches the window's side panel.
    pub fn set_ask_aside(&mut self, ask: Rc<dyn Fn(String, &mut Window, &mut App)>) {
        self.ask_aside = Some(ask);
    }

    /// How a bot's changed job reaches the window's side panel.
    pub fn set_show_job(&mut self, show: Rc<dyn Fn(&str, &mut App)>) {
        self.show_job = Some(show);
    }

    /// The change of a bot's job said here as `id`, as it stands.
    pub fn job_change(&self, id: &str) -> Option<JobChange> {
        let record = self.entries.iter().find_map(|entry| match entry {
            Entry::Changed { record, .. } if record.id == id && record.job().is_some() => Some((**record).clone()),
            _ => None,
        })?;
        let undo = self.undos.get(id);
        Some(JobChange {
            can_undo: !record.undone && undo.is_some_and(|undo| undo.past.is_none()),
            past: undo.and_then(|undo| undo.past.clone()),
            pressed: self.reopening.as_deref() == Some(id),
            failed: self.reopen_failed.get(id).cloned(),
            record,
        })
    }

    /// Opens it in the side panel.
    pub fn open_job(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(show) = self.show_job.clone() else { return };
        let id = id.to_owned();
        // (The panel reads the change from here.)
        cx.defer(move |cx| show(&id, cx));
    }

    pub fn undo_job_change(&mut self, id: &str, cx: &mut Context<Self>) {
        self.take_back(id, false, cx);
    }

    pub fn set_show_in_panel(&mut self, show: Rc<dyn Fn(&kuvo_box::shown_files::PanelShow, &mut App)>) {
        self.show_in_panel = Some(show);
    }

    /// What an agent showed in the side panel, opened: one shown while the conversation is open,
    /// at once; on its first read, the last one shown in the turn under way or just ended (since
    /// your last message), as the user comes back to it.
    fn open_panel_shows(&mut self, cx: &mut App) {
        let mut shows = Vec::new();
        let mut since_yours = 0;
        let mut steps = HashSet::new();
        for entry in &self.entries {
            let step = match entry {
                Entry::Message(message) => match &**message {
                    Message::User(_) => {
                        since_yours = shows.len();
                        continue;
                    }
                    Message::Assistant(step) => Some(step),
                    _ => None,
                },
                Entry::Steps { items, .. } => {
                    for (step, _) in items {
                        if steps.insert(step.id.clone()) {
                            shows.extend(kuvo_box::shown_files::panel_shows(step));
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some(step) = step.filter(|step| steps.insert(step.id.clone())) {
                shows.extend(kuvo_box::shown_files::panel_shows(step));
            }
        }
        let opened = match self.panel_shows.as_mut() {
            Some(seen) => shows.iter().rev().find(|show| !seen.contains(&show.id)).cloned(),
            None => shows[since_yours.min(shows.len())..].last().cloned(),
        };
        self.panel_shows.get_or_insert_with(HashSet::new).extend(shows.into_iter().map(|show| show.id));
        // (Once this view's update is done: opening it reads the conversation in view.)
        if let (Some(show), Some(open)) = (opened, self.show_in_panel.clone()) {
            cx.defer(move |cx| open(&show, cx));
        }
    }

    /// The bot whose own chat it is, as last heard; none for a session's.
    pub(crate) fn whose(&self) -> Option<&Whose> {
        self.bot.as_ref()
    }

    /// Whose conversation it is: a bot's (none: a session's), and the name of the computer it runs
    /// on.
    pub(crate) fn set_worker(&mut self, bot: Option<Whose>, computer: Option<String>, cx: &mut Context<Self>) {
        if self.bot != bot || self.computer_name != computer {
            if self.bot.is_some() != bot.is_some() {
                self.list.remeasure();
                cx.notify();
            }
            (self.bot, self.computer_name) = (bot, computer);
            self.working_changed(cx);
        }
    }

    /// The bots that are listed now, with how the first work of those agents made goes: what the
    /// cards they were created on say.
    pub(crate) fn set_made_bots(&mut self, bots: HashMap<String, Option<kuvo_box::bots::First>>, cx: &mut Context<Self>) {
        if *self.made_bots == bots { return; }
        self.made_bots = Rc::new(bots);
        for (ix, entry) in self.entries.iter().enumerate() {
            if matches!(entry, Entry::Proposed { .. } | Entry::Changed { .. }) { self.list.changed(ix); }
        }
        cx.notify();
    }

    /// The computer it runs on, by its key, where that isn't the window's own.
    pub(crate) fn computer(&self) -> Option<&str> {
        self.edit_computer.as_deref()
    }

    fn worker(&self, cx: &App) -> Worker {
        match &self.bot {
            Some(Whose { look: Some(look), .. }) => Worker::Bot { shape: Shape::of(&look.shape), color: look.color.clone().into(), material: Material::of(look.material.as_deref()) },
            Some(_) => Worker::Bot { shape: Shape::Round, color: "graphite".into(), material: Material::Flat },
            None => Worker::Agent(self.composer.read(cx).working_provider().unwrap_or_default().into()),
        }
    }

    /// What its working line says instead of what its turn was last heard doing: nobody can say
    /// now, or its box (one from before the line) says only that it works.
    pub fn working_instead(&self, cx: &App) -> Option<(Look, SharedString)> {
        let Some(Entry::Working(live)) = self.entries.last() else { return None };
        if let Some(away) = &self.away {
            let name = &away.computer.name;
            return Some((Look::Shut, match &self.wake {
                Some(wake) => wake.message.clone().into(),
                None if away.standby => format!("{name} is on standby").into(),
                None => format!("Can’t reach {name}").into(),
            }));
        }
        if self.checking {
            let words = self.computer_name.as_ref().map_or_else(|| "Checking…".into(), |name| format!("Checking with {name}"));
            return Some((Look::Shut, words.into()));
        }
        (!live.told && self.asks.read(cx).waits_for_answer()).then(|| (Look::You, "Needs your answer".into()))
    }

    /// Its working line drawn again.
    fn working_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.entries.last(), Some(Entry::Working(_))) {
            self.list.changed(self.entries.len() - 1);
            cx.notify();
        }
    }

    /// Its computer not heard while its turn runs: said once it has lasted, as a moment of it (it's
    /// opened, or read again) is nothing to say.
    fn note_unheard(&mut self, cx: &mut Context<Self>) {
        let unheard = self.running && self.away.is_none() && (self.cached || matches!(self.problem, Some(Problem::Failed(..))));
        if !unheard {
            self.unheard = None;
            self.checking = false;
        } else if self.unheard.is_none() {
            self.unheard = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CHECKING_AFTER).await;
                this.update(cx, |this, cx| {
                    this.checking = true;
                    this.working_changed(cx);
                })
                .ok();
            }));
        }
    }

    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    /// A subagent that takes no messages (its box's `messages`): its note in the composer's place,
    /// with the way to the conversation that started it; none for any other.
    pub fn set_refuses(&mut self, refuses: Option<Refuses>, cx: &mut Context<Self>) {
        let read_only = refuses.is_some() || self.chief.as_ref().is_some_and(|chief| chief.signing_in());
        self.composer.update(cx, |composer, cx| composer.set_read_only(read_only, cx));
        if self.refuses != refuses {
            self.refuses = refuses;
            cx.notify();
        }
    }

    /// Chief's guide, as its box says it; none for any other conversation. While nothing answers him
    /// and nothing that will is on its way, the sign-in takes the composer's place and nothing is
    /// sent.
    pub fn set_chief(&mut self, chief: Option<crate::chief::Shown>, cx: &mut Context<Self>) {
        let read_only = self.refuses.is_some() || chief.as_ref().is_some_and(|chief| chief.signing_in());
        self.composer.update(cx, |composer, cx| composer.set_read_only(read_only, cx));
        self.chief = chief;
        cx.notify();
    }

    pub fn chief(&self) -> Option<&crate::chief::Shown> {
        self.chief.as_ref()
    }

    /// Whether there's a composer to write in: nothing stands in its place.
    fn has_composer(&self, cx: &App) -> bool {
        self.takes_edits() && self.composer.read(cx).needed().is_none()
    }

    /// Whether what waits can be changed here: the composer comes for it, also while its
    /// conversation waits for a sign-in.
    fn takes_edits(&self) -> bool {
        self.refuses.is_none() && !self.chief.as_ref().is_some_and(crate::chief::Shown::signing_in)
    }

    /// The keyboard goes with what's there to use: to the page as something takes the composer's
    /// place, where the composer had it, and to the composer once it's back.
    fn keyboard_follows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has = self.has_composer(cx);
        if std::mem::replace(&mut self.had_composer, has) == has {
            return;
        }
        let at = if has { self.focus.is_focused(window) || self.in_place.contains_focused(window, cx) } else { self.composer.focus_handle(cx).contains_focused(window, cx) };
        if at {
            window.focus(&self.focus_handle(cx), cx);
        }
    }

    /// Whether the message `id` was taken back from here before it went, or couldn't go.
    pub(crate) fn never_went(&self, id: &str, cx: &App) -> bool {
        self.composer.read(cx).took_back(id)
    }

    pub(crate) fn couldnt_go(&self, id: &str, cx: &App) -> bool {
        self.composer.read(cx).outgoing().iter().any(|outgoing| outgoing.id == id && outgoing.failed.is_some())
    }

    /// What Chief asks first, which his chat shows in his greeting's place from then on.
    pub fn set_first_jobs(&mut self, jobs: Option<Entity<FirstJobs>>, cx: &mut Context<Self>) {
        if self.first_jobs != jobs {
            self.first_jobs = jobs;
            if !self.entries.is_empty() {
                self.list.changed(0);
            }
            cx.notify();
        }
    }

    /// Whether it was read and holds only its bot's greeting: nothing was said since.
    pub fn only_greets(&self) -> bool {
        self.has_answered() && self.entries.len() == 1 && self.greeting().is_some()
    }

    /// Whether its bot has said nothing after its greeting yet, or is still at it.
    pub(crate) fn is_unanswered(&self) -> bool {
        let answers = |entry: &Entry| matches!(entry, Entry::Words { .. } | Entry::Steps { .. } | Entry::Proposed { .. });
        self.running || !self.entries.iter().skip(1).any(answers)
    }

    /// Its bot's greeting, where that's among what's shown: what it says first, before anyone wrote.
    fn greeting(&self) -> Option<&Entry> {
        self.entries.first().filter(|entry| matches!(entry, Entry::Words { .. } | Entry::Steps { .. }))
    }

    /// Whether what was said with the message `id` of yours has its answer: its agent is done with it.
    pub(crate) fn was_answered(&self, id: &str) -> bool {
        let Some(at) = self.entries.iter().position(|entry| entry.key() == id && !matches!(entry, Entry::Outgoing { .. })) else { return false };
        let since = &self.entries[at + 1..];
        let next = since.iter().position(|entry| matches!(entry, Entry::Message(message) if matches!(&**message, Message::User(user) if !user.is_box_note())));
        (next.is_some() || !self.running) && since[..next.unwrap_or(since.len())].iter().any(|entry| matches!(entry, Entry::Words { .. } | Entry::Steps { .. } | Entry::Proposed { .. }))
    }

    /// The message `id` of yours comes down to its place from where its words were pressed (`from`,
    /// on the window, where that's known).
    pub(crate) fn comes_from(&mut self, id: String, from: Option<Pixels>, cx: &mut Context<Self>) {
        self.show_newest(cx);
        if let Some(from) = from.filter(|_| !cx.reduce_motion()) {
            self.flight = Some(Flight { id, from, since: cx.background_executor().now() });
        }
        cx.notify();
    }

    pub fn refuses(&self) -> Option<&Refuses> {
        self.refuses.as_ref()
    }

    /// Sets the quiet 1-line import reminder bar shown above an imported bot's composer.
    pub fn set_import_reminder(&mut self, bar: Option<ImportReminderBar>, cx: &mut Context<Self>) {
        self.import_reminder = bar;
        cx.notify();
    }

    /// The imported bot's reminder shown above the composer, if any.
    pub fn import_reminder(&self) -> Option<&kuvo_box::bot_import::Reminder> {
        self.import_reminder.as_ref().map(|bar| &bar.reminder)
    }

    /// What an imported bot still needs, as a row on its message box: small buttons and a dismiss ×.
    fn import_reminder_view(&self, cx: &App) -> Option<AnyElement> {
        let bar = self.import_reminder.as_ref()?;
        let open: Vec<&kuvo_box::bot_import::Need> = bar.reminder.items.iter().filter(|n| !n.done() && n.kind == "key").collect();
        if open.is_empty() {
            return None;
        }
        let buttons: Vec<AnyElement> = if !bar.keys_usable {
            // (Said once for all of them.)
            let names: Vec<&str> = open.iter().map(|need| need.name.as_str()).collect();
            vec![crate::bot_import::need_waiting("chat-need-waiting", &names.join(", "), &bar.computer, cx)]
        } else {
            open
                .into_iter()
                .enumerate()
                .map(|(ix, need)| {
                    let id = format!("chat-need-{ix}");
                    let label = need.button_label();
                    let on_key = bar.on_key.clone();
                    let need_owned = need.clone();
                    crate::bot_import::need_button(id, label, move |_, window, cx| on_key(need_owned.clone(), window, cx), cx)
                })
                .collect()
        };
        let on_dismiss = bar.on_dismiss.clone();
        let bot_id = bar.reminder.bot.clone();
        Some(
            kuvo_ui::on_box::row()
                .debug_selector(|| "chat-needs-line".into())
                .child(div().flex_1().min_w_0().py(space::S1).flex().flex_wrap().items_center().gap(space::S2).children(buttons))
                .child(
                    div()
                        .flex_none()
                        .debug_selector(|| "chat-reminder-dismiss".into())
                        .child(
                            Button::icon_only("chat-reminder-dismiss", IconName::Close, "Dismiss")
                                .ghost()
                                .size(ButtonSize::Small)
                                .on_click(move |_, window, cx| on_dismiss(bot_id.clone(), window, cx)),
                        ),
                )
                .into_any_element(),
        )
    }

    /// In the composer's place, for a subagent that takes no messages: why, in its box's words, and
    /// Open on the conversation that started it, where you write to it.
    fn refused_bar(&self, refuses: &Refuses) -> AnyElement {
        let bars = self.bars.clone();
        let notice = kuvo_ui::Notice::inline("subagent-no-messages", Tone::Info, refuses.note.clone()).icon(IconName::Bot).callout();
        match refuses.parent.clone() {
            Some((id, title)) => notice.trailing(
                div().debug_selector(|| "open-parent".into()).child(
                    Button::new("open-parent", format!("Open {title}"))
                        .size(ButtonSize::Small)
                        .on_click(move |_, window, cx| bars.update(cx, |bars, cx| bars.open(&id, None, window, cx))),
                ),
            ),
            None => notice,
        }
        .into_any_element()
    }

    /// The activity control for this conversation.
    pub fn bars(&self) -> &Entity<WorkBars> {
        &self.bars
    }

    /// Draws as though the pointer were on row `key` (for shots).
    #[cfg(feature = "stand-in")]
    pub fn hover_row(&mut self, key: &str, cx: &mut Context<Self>) {
        self.hovered_row = Some(key.to_owned());
        cx.notify();
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// What the header over the waiting messages says of a usage limit, and its note, as drawn.
    pub fn limit_header_words(&self, cx: &App) -> Option<(String, Option<String>)> {
        self.limit_header.read(cx).words()
    }

    pub fn list(&self) -> &ChatListState {
        &self.list
    }

    pub fn selection(&self) -> &SelectionState {
        &self.selection
    }

    /// What's selected, as it's copied (empty: nothing is).
    pub fn selected_text(&self) -> String {
        self.selection_text(false)
    }

    fn clipboard_text(&self) -> String {
        let items = self.chat_references.items();
        self.selection.clipboard_text(&self.entries, Entry::key, |entry| self.units_of(entry, &self.open, items.as_deref()))
    }

    fn selection_text(&self, markdown: bool) -> String {
        let items = self.chat_references.items();
        self.selection.text(&self.entries, Entry::key, |entry| self.units_of(entry, &self.open, items.as_deref()), markdown)
    }

    /// The rows' text as copying sees it (for shots and tests to select in).
    pub fn units(&self) -> Vec<(SharedString, Vec<selection::Unit>)> {
        let items = self.chat_references.items();
        self.entries.iter().map(|entry| (SharedString::from(entry.key().to_owned()), self.units_of(entry, &self.open, items.as_deref()))).collect()
    }

    /// Selects from the first `from` to the end of the first `to` after it (for shots and tests).
    pub fn select_text(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = self.selection.select_text(&self.units(), from, to);
        window.focus(&self.transcript, cx);
        cx.notify();
        found
    }

    /// The row whose Copy was just used (for tests).
    pub fn copied_row(&self) -> Option<String> {
        self.copied.as_ref().map(|(key, _)| key.clone())
    }

    /// Copies message `key`'s text (as Markdown) from the row's Copy: a check shows for two seconds.
    fn copy_message(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(text) = self.copied_text(key) else { return };
        selection::copy_to_clipboard(text, cx);
        let clicks = self.copied.as_ref().map_or(0, |(_, clicks)| *clicks) + 1;
        self.copied = Some((key.to_owned(), clicks));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
            this.update(cx, |this, cx| {
                if this.copied.as_ref().is_some_and(|(_, latest)| *latest == clicks) {
                    this.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The rows of the reply that ends at row `end` (its last words), in order. In a bot's chat
    /// those words are a message of their own.
    fn reply_rows(&self, end: usize) -> Vec<usize> {
        if self.bot.is_some() { return vec![end]; }
        entries::reply_ends(&self.entries).into_iter().enumerate().filter(|(_, at)| *at == Some(end)).map(|(ix, _)| ix).collect()
    }

    /// What Copy under row `key` takes, as Markdown: yours, or the whole reply it ends (all of
    /// the agent's words in it, a paragraph apart).
    fn copied_text(&self, key: &str) -> Option<String> {
        let ix = self.entries.iter().position(|entry| entry.key() == key)?;
        if !matches!(self.entries[ix], Entry::Words { .. }) {
            return entries::copyable(&self.entries[ix]).map(|(text, _)| text);
        }
        let words: Vec<String> = self.reply_rows(ix).into_iter().filter_map(|at| entries::copyable(&self.entries[at]).map(|(text, _)| text)).collect();
        (!words.is_empty()).then(|| words.join("\n\n"))
    }

    /// Replies to message `key` whole, from the row's Quote: the same quote as the menu's Reply;
    /// under a reply, the whole reply's words.
    fn quote_message(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.entries.iter().position(|entry| entry.key() == key) else { return };
        let text = if matches!(self.entries[ix], Entry::Words { .. }) {
            self.reply_rows(ix).into_iter().filter(|at| matches!(self.entries[*at], Entry::Words { .. })).map(|at| self.message_text(at)).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n")
        } else {
            self.message_text(ix)
        };
        self.quote(&text, window, cx);
    }

    /// Quote, over what's selected: a reply box opens under it, the keyboard in it; what's written
    /// there joins the message with the quote (the composer's `commit_reply`).
    pub fn quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        self.quoting.open(&self.selection, &self.composer, &text, window, cx);
        cx.notify();
    }

    /// Ask in Side Chat, over what's selected: a new side chat asks about it, quoted.
    pub fn ask_selection_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        let Some(ask) = self.ask_aside.clone().filter(|_| !text.is_empty()) else { return };
        self.selection.clear();
        // (After this view's update: the window reads it as it opens the side chat.)
        window.defer(cx, move |window, cx| ask(text, window, cx));
        cx.notify();
    }

    /// The bar over a selection just finished (Ask in side chat, where the window has side chats,
    /// and Quote).
    fn selection_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let aside: Option<crate::quote_reply::OnBar<Self>> = self.ask_aside.is_some().then(|| Rc::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| this.ask_selection_aside(window, cx)) as crate::quote_reply::OnBar<Self>);
        self.quoting.bar(&self.selection, &self.composer, aside, Some(Rc::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| this.quote_selection(window, cx))), Some(Rc::new(|this, _, cx| {
            selection::copy_to_clipboard(this.selection_text(true), cx);
            this.selection.put_card_away();
            cx.notify();
        })), cx)
    }

    fn copy(&mut self, _: &selection::Copy, _: &mut Window, cx: &mut Context<Self>) {
        selection::copy_to_clipboard(self.clipboard_text(), cx);
    }

    fn select_all(&mut self, _: &selection::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        // From the first row with text to the last (not "Working…", which goes when the turn ends).
        let rows: Vec<&str> = self.entries.iter().filter(|entry| !self.units_of(entry, &self.open, None).is_empty()).map(Entry::key).collect();
        if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
            self.selection.select_all(first, last);
            cx.notify();
        }
    }

    /// What a right-click in the messages offers: the link's address (on a link), Copy, Select All.
    fn transcript_menu(view: &Entity<ConversationView>, window: &mut Window, cx: &mut App) -> Entity<Menu> {
        let selection = view.read(cx).selection.clone();
        let link = selection.link_at(window.mouse_position());
        let has_selection = !selection.is_empty();
        // (Nothing selected: the message under the pointer is what's quoted.)
        let under = if has_selection { None } else { view.read(cx).message_at(window.mouse_position()) };
        let quotes = has_selection || under.is_some();
        let asks_aside = view.read(cx).ask_aside.is_some();
        let (copy_view, all_view, quote_view, aside_view) = (view.clone(), view.clone(), view.clone(), view.clone());
        cx.new(|cx| {
            let mut menu = Menu::new(cx);
            if let Some(link) = link {
                menu = menu.entry(MenuEntry::new("Copy Link").on_select(move |_, cx| selection::copy_to_clipboard(link.clone(), cx))).separator();
            }
            let menu = menu.entry(MenuEntry::new("Copy").shortcut(selection::COPY_KEYS).disabled(!has_selection).on_select(move |_, cx| {
                let text = copy_view.read(cx).clipboard_text();
                selection::copy_to_clipboard(text, cx);
            }))
            .entry(MenuEntry::new(if has_selection { "Quote" } else { "Reply" }).disabled(!quotes).on_select(move |window, cx| match under {
                Some(ix) => {
                    let text = quote_view.read(cx).message_text(ix);
                    quote_view.update(cx, |this, cx| this.quote(&text, window, cx));
                }
                None => quote_view.update(cx, |this, cx| this.quote_selection(window, cx)),
            }));
            let menu = if has_selection && asks_aside {
                menu.entry(MenuEntry::new("Ask in Side Chat").on_select(move |window, cx| aside_view.update(cx, |this, cx| this.ask_selection_aside(window, cx))))
            } else {
                menu
            };
            menu.entry(MenuEntry::new("Select All").shortcut(selection::SELECT_ALL_KEYS).on_select(move |window, cx| {
                all_view.update(cx, |this, cx| this.select_all(&selection::SelectAll, window, cx));
            }))
        })
    }

    /// Replies to `text`: it goes into the composer as a quote, the keyboard there to answer it.
    pub fn quote(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.quote(text, cx));
        let focus = self.composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// The message row at `point` in the window (not the way back, nor the run under way).
    pub fn message_at(&self, point: gpui::Point<gpui::Pixels>) -> Option<usize> {
        // (By the text drawn there, as a selection finds it.)
        let row = self.selection.spot_at(point)?.unit.row;
        self.entries.iter().position(|entry| entry.key() == row.as_ref() && matches!(entry, Entry::Message(_) | Entry::Outgoing { .. }) && !self.units_of(entry, &self.open, None).is_empty())
    }

    /// Row `ix`'s words as a quote takes them: its text as copying sees it, the parts apart.
    pub fn message_text(&self, ix: usize) -> String {
        let items = self.chat_references.items();
        let text = self.entries.get(ix).map(|entry| self.units_of(entry, &self.open, items.as_deref()).into_iter().map(|unit| unit.text.to_string()).collect::<Vec<_>>().join("\n\n")).unwrap_or_default();
        kuvo_ui::markdown::plain_items(&text)
    }

    /// Why the page before couldn't be read, while that's said.
    pub fn earlier_failed(&self) -> Option<&str> {
        self.earlier_failed.as_deref()
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }

    /// Does what the box offered beside why it couldn't be read (Try Again: its coding agents
    /// started again). Once they run, the line goes and it's read again on its own; still not,
    /// the box's words as it says them now.
    pub fn take_action(&mut self, action: Offered, cx: &mut Context<Self>) {
        if self.taking_action {
            return;
        }
        self.taking_action = true;
        cx.notify();
        let client = self.client.clone();
        let done = move |this: &mut ConversationView, done: kuvo_box::Result<()>, cx: &mut Context<ConversationView>| {
            this.taking_action = false;
            match done {
                Ok(()) => {
                    if matches!(this.problem, Some(Problem::Failed(..))) {
                        this.problem = None;
                    }
                }
                Err(error) => this.take(ConversationUpdate::Failed(error), cx),
            }
            cx.notify();
        };
        if !self.live {
            let answer = client.take_action(&action);
            done(self, answer, cx);
            return;
        }
        self.tasks.push(cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { client.take_action(&action) }).await;
            this.update(cx, |this, cx| done(this, answer, cx)).ok();
        }));
    }

    /// Its line's button, where the box offers one: busy while it goes.
    fn action_button(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let Some(Problem::Failed(_, Some(action))) = &self.problem else { return None };
        let (action, label) = (action.clone(), action.label.clone());
        let view = cx.entity().downgrade();
        Some(
            div()
                .debug_selector(|| "conversation-problem-action".into())
                .flex_none()
                .child(Button::new("conversation-problem-action", label).ghost().size(ButtonSize::Small).disabled(self.taking_action).on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.take_action(action.clone(), cx)).ok();
                }))
                .into_any_element(),
        )
    }

    /// The transcript and queue arrive independently. A transcript receipt
    /// supersedes the waiting copy, whichever stream was read last.
    fn omit_arrived(queue: &mut Queue, arrived: impl Fn(&str) -> bool) -> bool {
        let Some(items) = &mut queue.items else { return false };
        let before = items.len();
        items.retain(|item| !arrived(&item.id));
        if items.len() == before {
            return false;
        }
        if !items.iter().any(|item| item.delivery_line.is_some()) {
            queue.delivery_line = None;
        }
        true
    }

    /// The transcript and queue travel separately. Apply them in one update
    /// with whatever Activity has by the next frame. A failure or the upper
    /// bound releases even a partial answer.
    fn finish_catch_up(&mut self, release: bool, cx: &mut Context<Self>) {
        let Some(pending) = &self.catch_up else { return };
        let activity = self.bars.read(cx).activity_read();
        if !release && !matches!(activity, ActivityRead::Failed) {
            if !pending.ready() { return; }
            if matches!(activity, ActivityRead::Waiting) {
                cx.notify();
                return;
            }
        }
        let Some(pending) = self.catch_up.take() else { return };
        if let Some((queue, read)) = pending.queue {
            self.show_queue(queue, read, pending.transcript.is_none(), cx);
        }
        if let Some(chat) = pending.transcript {
            self.take(ConversationUpdate::Conversation(chat), cx);
        }
        self.bars.update(cx, |bars, cx| bars.show_background(cx));
    }

    pub fn take_queue(&mut self, queue: Queue, cx: &mut Context<Self>) {
        let read = Reading::start();
        if let Some(pending) = &mut self.catch_up {
            let failed = queue.unavailable || (queue.complete.is_none() && queue.items.is_none());
            if queue.complete == Some(true) || !pending.queue.as_ref().is_some_and(|(last, _)| last.complete == Some(true)) {
                pending.queue = Some((queue, read));
            }
            self.finish_catch_up(failed, cx);
        } else {
            self.show_queue(queue, read, true, cx);
        }
    }

    fn show_queue(&mut self, mut queue: Queue, read: Reading, redraw: bool, cx: &mut Context<Self>) {
        let complete = (queue.complete == Some(true) && queue.items.is_some()).then_some(read);
        if queue.complete == Some(false) {
            if queue.items.as_ref().is_none_or(Vec::is_empty) { return; }
            // The outbox may add drafts. It can't replace the owner's rows
            // or its instructions about a pause, a limit or an account.
            let mut previous = self.queue.clone();
            if let Some(items) = queue.items.take() {
                let rows = previous.items.get_or_insert_default();
                for item in items {
                    if let Some(before) = rows.iter_mut().find(|row| row.id == item.id) {
                        if before.delivery_line.is_some() { *before = item; }
                    } else {
                        rows.push(item);
                    }
                }
            }
            if queue.delivery_line.is_some() { previous.delivery_line = queue.delivery_line; }
            queue = previous;
        } else if queue.items.is_none() {
            queue.items = self.queue.items.clone();
            queue.bar.running = self.queue.bar.running.clone();
        }
        Self::omit_arrived(&mut queue, |id| self.received.contains(id));
        self.waiting.reconcile(self.queue.items.as_deref().unwrap_or_default(),
            queue.items.get_or_insert_default(), |item| &item.id, complete);
        if let Some(since) = self.waiting.unconfirmed() {
            // Only a new omission arms a check. Give the delivery event and
            // its usual page read a chance to account for the hand-off first.
            if complete == Some(since) && self.confirmation.is_none() && self.follow.is_some() && !self.paused {
                let wait = cx.background_executor().timer(CATCH_UP_LIMIT);
                self.confirmation = Some(cx.spawn(async move |this, cx| {
                    wait.await;
                    let _ = this.update(cx, |this, _| {
                        this.confirmation = None;
                        if let (Some(follow), Some(since)) = (&this.follow, this.waiting.unconfirmed()) {
                            follow.confirm_after(since);
                        }
                    });
                }));
            }
        } else {
            self.confirmation = None;
        }
        // Held at a usage limit: what's said over what waits, in its own view.
        let go = queue.bar.idle.go.clone().filter(|go| go.id == "resume");
        let said = queue.limit_said().cloned();
        self.limit_header.update(cx, |header, cx| header.set(said, go.clone(), cx));
        // (Only its countdown changed, a minute on: nothing else is drawn again.)
        let quiet = |queue: &Queue| {
            let mut queue = queue.clone();
            for said in [queue.limit.as_mut().and_then(|limit| limit.said.as_mut()), queue.waits_for_you.as_mut().and_then(|wait| wait.said.as_mut())].into_iter().flatten() {
                said.countdown = None;
                said.status.clear();
            }
            queue
        };
        if quiet(&queue) == quiet(&self.queue) && queue.limit_said().is_some() {
            self.queue = queue;
            return;
        }
        self.queue = queue;
        self.queue_failed = None;
        let waiting: HashMap<&str, &Item> = self.queued().iter().map(|item| (item.id.as_str(), item)).collect();
        // Its rows take the place of the local sending offers.
        let line = self.queue.delivery_line.clone();
        let only_queues = self.queue.bar.only_queues();
        let needs = self.queue.needs.clone();
        let resumes = go.filter(|_| needs.is_some());
        self.composer.update(cx, |composer, cx| {
            composer.set_queue_needs(needs, resumes, cx);
            composer.queue_has(&waiting, cx);
            composer.take_delivery_line(line, cx);
            composer.set_only_queues(only_queues, cx);
        });
        if redraw { self.show_outgoing(cx); } else { self.tell_has_queue(cx); }
    }

    /// Include messages still on their way when checking whether a new message would wait.
    fn tell_has_queue(&self, cx: &mut App) {
        let has = !self.queue_items().is_empty() || self.composer.read(cx).outgoing().iter().any(|outgoing| {
            outgoing.is_queued() && !outgoing.arrived && outgoing.at_box.is_none()
        });
        self.composer.update(cx, |composer, cx| composer.set_has_queue(has, cx));
    }

    /// What the queue over the composer draws of its box's: every message waiting but those
    /// handed to the agent for its next step (the conversation draws those).
    fn queue_items(&self) -> Vec<&Item> {
        self.queued().iter().filter(|item| item.shown_in.as_deref() == Some("composer")).collect()
    }

    /// Edit a waiting message without taking it out of its queue.
    pub fn edit_waiting(&mut self, item: String, queued: bool, cx: &mut Context<Self>) {
        let (client, session) = (self.client.clone(), self.session.clone());
        let delivery = self.composer.read(cx).delivery_box().clone();
        let id = item.clone();
        let open = move || {
            match delivery.open(&session, &id) {
                Err(not) if not.elsewhere() => {}
                opened => return opened,
            }
            client.open_queued(&session, &id)
        };
        let opened = move |this: &mut ConversationView, opened: Result<kuvo_box::queue::Opened, kuvo_box::queue::NotEdited>, cx: &mut Context<ConversationView>| {
            use kuvo_box::queue::NotEdited;
            match opened {
                Ok(opened) => {
                    this.queue_failed = None;
                    this.composer.update(cx, |composer, cx| composer.begin_edit(item, opened, queued, cx));
                }
                // (In its box's words.)
                Err(NotEdited::Delivered(said, _) | NotEdited::Gone(said, _)) => this.queue_failed = Some(said),
                Err(NotEdited::Busy(said)) => this.queue_failed = Some(said),
                Err(NotEdited::Stale(..)) => this.queue_failed = None,
                Err(NotEdited::Failed(error)) => this.queue_failed = Some(format!("It couldn’t be opened to edit: {}", kuvo_box::accounts::said(&error))),
            }
            cx.notify();
        };
        self.tasks.push(cx.spawn(async move |this, cx| {
            let answer = cx.background_executor().spawn(async move { open() }).await;
            this.update(cx, |this, cx| opened(this, answer, cx)).ok();
        }));
    }

    /// Yours sent from here for after the run that its box's queue doesn't list yet: drawn in the
    /// queue at once, as the box's row will be, until its row takes their place. What's offered on
    /// one is what its box said beforehand (`sendingOffer`); its row's own, once it's listed.
    pub fn pending_queued(&self, cx: &App) -> Vec<Item> {
        let mut offer = self.client.sending_offer();
        if let Some(offer) = &mut offer && self.queue.bar.only_queues() {
            // (Nothing to steer it into: its row offers the next in its menu, Send Now.)
            offer.actions.running.menu.retain(|action| action.id != "steer");
            offer.actions.running.go = offer.actions.running.menu.first().cloned();
        }
        let listed: HashSet<&str> = self.queued().iter().map(|item| item.id.as_str()).collect();
        self.composer.read(cx).outgoing().iter()
            .filter(|outgoing| outgoing.is_queued() && !outgoing.arrived && outgoing.failed.is_none() && !listed.contains(outgoing.id.as_str()))
            .map(|outgoing| Item {
                id: outgoing.id.clone(), words: outgoing.words.clone(),
                files: outgoing.files.iter().filter_map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned())).collect(),
                from: None, on: "sending".into(), delivery: ItemDelivery::Queue, held: false, revision: 0, attached: Vec::new(), attachments: None, delivery_line: None,
                actions: offer.as_ref().map(|offer| offer.actions.clone()), shown_in: offer.as_ref().map(|offer| offer.shown_in.clone()), from_session: None,
            })
            .collect()
    }

    /// The rows of the box's conversation (`rows`), with yours on their way after them (before the
    /// run under way, which stays last).
    fn with_outgoing(&self, mut rows: Vec<Entry>, mut revisions: Vec<u64>, cx: &App) -> (Vec<Entry>, Vec<u64>) {
        // The newest usage limit's row says how it goes on, as the queue says it while it's held,
        // and, once it isn't, that it went on (#5631).
        let held = self.queue.limit_said().map(|said| said.row.clone());
        for (entry, revision) in rows.iter_mut().zip(revisions.iter_mut()) {
            if let Entry::Limit { detail, past, live, .. } = entry {
                let now = if *live { held.clone().or_else(|| past.clone()) } else { past.clone() };
                if *detail != now {
                    use std::hash::{Hash, Hasher};
                    let mut hash = std::collections::hash_map::DefaultHasher::new();
                    now.hash(&mut hash);
                    *revision ^= hash.finish() >> 2;
                    *detail = now;
                }
            }
        }
        // (Yours on their way are after the newest.)
        if self.back.is_some() {
            return (rows, revisions);
        }
        let at = if matches!(rows.last(), Some(Entry::Working(_))) { rows.len() - 1 } else { rows.len() };
        let running = self.running;
        let present: HashSet<_> = rows.iter().filter_map(|entry| match entry {
            Entry::Message(message) => Some(message.id()),
            _ => None,
        }).collect();
        // Each message on its way is drawn in one place, by its id, from the moment it's sent until
        // the conversation has it: where its box's queue says it waits (its rows over the
        // composer, or here for the agent's next step), else where sending it put it (a send here,
        // Send After in the queue), and here once handed to the agent. Failures and interrupted
        // owner receipts stay here, saying so.
        let listed: HashMap<&str, &Item> = self.queued().iter().map(|item| (item.id.as_str(), item)).collect();
        let mine = self.composer.read(cx).outgoing();
        let mut drawn: Vec<(Entry, u64)> = mine.iter()
            .filter(|outgoing| !outgoing.arrived && !present.contains(outgoing.id.as_str()))
            .filter_map(|outgoing| match listed.get(outgoing.id.as_str()) {
                Some(item) if item.shown_in.as_deref() == Some("conversation") => Some(Entry::outgoing(outgoing, running, item.delivery_line.clone())),
                Some(_) => None,
                // (Queued and on its way, its receipt still to come: in the queue, never here as if sent.)
                None if outgoing.is_queued() && outgoing.failed.is_none() => None,
                // (Its box said it took it, for the agent's next step: it says so at once.)
                None => Some(Entry::outgoing(outgoing, running && outgoing.taken && outgoing.at_box.is_none() && !outgoing.is_queued(), None)),
            })
            .collect();
        let elsewhere = |item: &&Item| item.shown_in.as_deref() == Some("conversation") && !present.contains(item.id.as_str()) && !mine.iter().any(|outgoing| outgoing.id == item.id);
        // One that isn't yours, for its next step: a line, as it's drawn once it's read (#5631),
        // never as if you wrote it.
        drawn.extend(self.queued().iter().filter(elsewhere).filter_map(|item| {
            let from = item.from.as_deref()?;
            let session = item.from_session.clone().unwrap_or_default();
            let kuvo = match from {
                "Wake-up" => serde_json::json!({ "wake": { "summary": item.words, "note": item.words } }),
                _ => serde_json::json!({ "parts": { "words": item.words, "mail": { "name": from, "session": session } } }),
            };
            let row = serde_json::json!({ "type": "user", "id": item.id, "time": { "created": self.now() }, "text": item.words, "metadata": { "kuvo": kuvo } });
            let message: kuvo_box::messages::Message = serde_json::from_value(row).ok()?;
            Some((Entry::Message(Box::new(message)), if running { u64::MAX - 2 } else { u64::MAX }))
        }));
        // For its next step from elsewhere (another device, a Steer from the queue): here too.
        drawn.extend(self.queued().iter()
            .filter(elsewhere)
            .filter(|item| item.is_yours())
            .map(|item| {
                // (Its pictures as pictures, where its box says where they are; the rest by name.)
                let pictures = kuvo_box::pictures::of_queued(&item.id, &item.attached);
                let said = item.attachments.as_deref().unwrap_or_default();
                let mut left: Vec<&kuvo_box::pictures::Picture> = pictures.iter().collect();
                let mut files: Vec<Carried> = said.iter()
                    .map(|each| {
                        let picture = (each.kind == kuvo_box::attachments::TileKind::Picture)
                            .then(|| left.iter().position(|picture| picture.name.as_deref() == Some(each.name.as_str())))
                            .flatten()
                            .map(|at| left.remove(at));
                        let how = picture.map_or(How::Bare { size: each.size }, |picture| How::Picture(picture.id.clone()));
                        Carried { name: each.name.clone(), how, said: each.tile(), uri: each.uri.clone().flatten() }
                    })
                    .collect();
                // (A picture its box keeps that it didn't name: still shown.)
                files.extend(left.into_iter().map(|picture| Carried::new(picture.name.clone().unwrap_or_else(|| "Picture".into()), How::Picture(picture.id.clone()))));
                (item, files, pictures)
            })
            .map(|(item, files, pictures)| (Entry::Outgoing {
                id: item.id.clone(), words: item.words.clone(), pasted: Vec::new(), files, pictures,
                failed: None, waits: running, held: false, editing: false, delivery_line: item.delivery_line.clone(), at_end: false,
            }, if running { u64::MAX - 2 } else { u64::MAX })));
        // (Steered from elsewhere, where its agent reads it only once it finishes.)
        if self.queue.bar.only_queues() {
            for (entry, revision) in &mut drawn {
                if let Entry::Outgoing { at_end, .. } = entry {
                    *at_end = true;
                    *revision = revision.wrapping_sub(8);
                }
            }
        }
        // (Waiting for what its box says under it, nothing running: Edit and Remove, as for one
        // that's still here.)
        for (entry, _) in &mut drawn {
            if let Entry::Outgoing { id, failed: None, held, .. } = entry && !running && listed.get(id.as_str()).is_some_and(|item| item.goes_by_itself()) {
                *held = true;
            }
        }
        // (Its agent has it: drawn again, without what was offered on it.)
        for (entry, revision) in &mut drawn {
            if let Entry::Outgoing { id, .. } = entry && listed.get(id.as_str()).is_some_and(|item| item.handed_over()) {
                *revision = u64::MAX - 4;
            }
        }
        // (The one the composer holds to change says so where it's drawn.)
        if let Some(editing) = self.composer.read(cx).editing_id() {
            for (entry, revision) in &mut drawn {
                if let Entry::Outgoing { id, editing: shown, .. } = entry && id == editing {
                    *shown = true;
                    *revision = revision.wrapping_add(1);
                }
            }
        }
        let (outgoing, outgoing_revisions): (Vec<Entry>, Vec<u64>) = drawn.into_iter().unzip();
        rows.splice(at..at, outgoing);
        revisions.splice(at..at, outgoing_revisions);
        (rows, revisions)
    }

    /// Yours on their way drawn again, as the composer says they changed.
    fn show_outgoing(&mut self, cx: &mut Context<Self>) {
        if !self.read {
            self.tell_has_queue(cx);
            cx.notify();
            return;
        }
        let (rows, revisions) = self.rows_read();
        let (mut rows, mut revisions) = self.with_outgoing(rows, revisions, cx);
        self.quiet_line(&mut rows, &mut revisions, cx);
        self.show(rows, revisions, cx);
        self.tell_has_queue(cx);
        // (Yours on their way show the pictures they carry.)
        self.note_sent(cx);
        self.find_pictures();
        self.read_pictures(cx);
        cx.notify();
    }

    /// The pictures of yours sent from here whose copy came without them.
    fn note_sent(&mut self, cx: &App) {
        self.sent_pictures = self.composer.read(cx).outgoing().iter().filter(|outgoing| outgoing.arrived).map(|outgoing| (outgoing.id.clone(), kuvo_box::pictures::of_sending(&outgoing.id, &outgoing.files))).filter(|(_, pictures)| !pictures.is_empty()).collect();
    }

    pub fn queued(&self) -> &[Item] {
        self.queue.items.as_deref().unwrap_or_default()
    }

    /// The messages before those read, where there may be some: asked for once for each way back
    /// (as the top row shows, a message asked for is older, or ↑ in the composer goes past them).
    fn ask_earlier(&self) {
        match self.back {
            Some(_) => self.want(kuvo_box::messages::Way::Earlier),
            None => self.ask_before_newest(),
        }
    }

    fn ask_before_newest(&self) {
        let earlier = self.beside().map_or_else(|| self.earlier.clone(), |live| live.earlier.clone());
        if let (Some(follow), Some(cursor)) = (&self.follow, earlier) {
            let mut asked = self.asked_earlier.borrow_mut();
            if asked.as_deref() != Some(cursor.as_str()) {
                *asked = Some(cursor);
                follow.load_earlier();
            }
        }
    }

    /// Yours, newest first, for ↑ in the composer: those waiting in its queue, then those it has
    /// (as many as are read: the newest, and earlier pages read as you scrolled back).
    fn sent_before(&self) -> (Vec<kuvo_box::recall::Recalled>, Vec<kuvo_box::recall::Recalled>) {
        let waiting = self.queued().iter().rev().filter_map(kuvo_box::recall::of_item).collect();
        let beside = self.beside().map(|live| entries::entries(live.clone()).0);
        let sent = beside
            .as_ref()
            .unwrap_or(&self.entries)
            .iter()
            .rev()
            .filter_map(|entry| match entry {
                Entry::Message(message) => match &**message {
                    Message::User(user) => kuvo_box::recall::of_message(user),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        (waiting, sent)
    }

    /// Takes `item` out of the queue; `edit`: its words and files back in the composer, to change
    /// and send again.
    pub fn unqueue(&mut self, item: String, edit: bool, cx: &mut Context<Self>) {
        match queue_removal::Pending::begin(self.queue_removal_folder.as_deref(), item, edit) {
            Ok(Some(pending)) => self.run_queue_removal(pending, cx),
            Ok(None) => {}
            Err(error) => {
                self.queue_failed = Some(format!("It couldn’t save the queue removal: {error}"));
                cx.notify();
            }
        }
    }

    fn run_queue_removal(&mut self, pending: queue_removal::Pending, cx: &mut Context<Self>) {
        let item = pending.removal.item.clone();
        if !self.queue_removals.insert(item.clone()) { return }
        // Still on its way here (sent, not listed yet): its box takes it out as it arrives.
        let arriving = self.pending_queued(cx).iter().any(|outgoing| outgoing.id == item);
        let (client, session) = (self.client.clone(), self.session.clone());
        let composer = self.composer.clone();
        let delivery = composer.read(cx).delivery_box().clone();
        let keep = composer.read(cx).keep_for_result();
        // Asked once: its box answers once whatever was out to the agent is answered (PROTOCOL.md,
        // "Sending without waiting"). One its box didn't take now (no answer, or busy) is offered
        // again, under its receipt, once that box is next heard from: never on a timer of the app's own.
        let heard = delivery.client.clone();
        cx.spawn(async move |this, cx| {
            let _keep = keep;
            let result = loop {
                let (reader, session_id, item_id, receipt) = (client.clone(), session.clone(), item.clone(), pending.receipt().map(str::to_owned));
                let delivery = delivery.clone();
                let result = cx.background_executor().spawn(async move {
                    let outcome = delivery.remove(&session_id, &item_id, receipt.as_deref());
                    if !outcome.as_ref().is_err_and(|error| error.status() == Some(404)) { return outcome; }
                    reader.remove_queued_with_receipt(&session_id, &item_id, receipt.as_deref(), arriving)
                }).await;
                let Err(error) = &result else { break result };
                if pending.receipt().is_none() || !kuvo_box::queue::not_now(error) { break result }
                let back = heard.line().next_heard();
                let _ = this.update(cx, |this, cx| {
                    this.queue_failed = Some(format!("It couldn’t be taken out of the queue yet: {error}"));
                    cx.notify();
                });
                let _ = back.recv().await;
            };
            if let Ok(removed) = &result {
                // The composer lives in the workspace even when the conversation view has closed.
                cx.update(|cx| composer.update(cx, |composer, cx| {
                    composer.let_go(&item, cx);
                    composer.take_back(&item, cx);
                    if let (true, Some(removed)) = (pending.removal.edit, removed) {
                        composer.restore_queue_removal(removed, cx);
                    }
                }));
                let _ = this.update(cx, |this, cx| {
                    this.waiting.removed(&item);
                    if Self::omit_arrived(&mut this.queue, |id| id == item) {
                        this.composer.update(cx, |composer, cx| composer.take_delivery_line(this.queue.delivery_line.clone(), cx));
                        this.show_outgoing(cx);
                    }
                });
                if let Some(receipt) = removed.as_ref().and_then(|removed| removed.receipt.clone()) {
                    loop {
                        let (ack, session, item_id, token) = (client.clone(), session.clone(), item.clone(), receipt.clone());
                        let delivery = delivery.clone();
                        let acked = cx.background_executor().spawn(async move {
                            let outcome = delivery.acknowledge_removal(&session, &item_id, &token);
                            if !outcome.as_ref().is_err_and(|error| error.status() == Some(404)) { return outcome; }
                            ack.acknowledge_queued_removal(&session, &item_id, &token)
                        }).await;
                        match acked {
                            Ok(()) => {
                                pending.finish();
                                cx.update(|cx| composer.update(cx, |composer, _| composer.acknowledged_queue_removal(&receipt)));
                                break;
                            }
                            Err(error) if pending.receipt().is_some() && kuvo_box::queue::not_now(&error) => {
                                let _ = heard.line().next_heard().recv().await;
                            }
                            Err(_) => break,
                        }
                    }
                } else {
                    pending.finish();
                }
            } else if result.as_ref().is_err_and(|error| error.status() == Some(404)) {
                pending.finish();
            }
            this.update(cx, |this, cx| {
                this.queue_removals.remove(&item);
                match result {
                    Ok(_) => this.queue_failed = None,
                    Err(error) => this.queue_failed = Some(format!("It couldn’t be taken out of the queue: {error}")),
                }
                // (Read again at once where nothing follows it: tests and shots.)
                if !this.live
                    && let Ok(queue) = this.composer.read(cx).delivery_box().queue(&this.session)
                {
                    this.take_queue(queue, cx);
                }
                cx.notify();
            })
            .ok();
        }).detach();
    }

    /// Steer: a queued message to the agent at its next step, its run going on.
    pub fn steer_queued(&mut self, item: String, cx: &mut Context<Self>) {
        let (client, session) = (self.client.clone(), self.session.clone());
        let delivery = self.composer.read(cx).delivery_box().clone();
        self.queue_change(move || {
            let outcome = delivery.change(&session, &item, false);
            if !outcome.as_ref().is_err_and(|error| error.status() == Some(404)) { return outcome; }
            client.steer_queued(&session, &item)
        }, "It couldn’t be steered in", cx);
    }

    /// Send Now: a waiting message to the agent right away, the step under way stopped for it.
    pub fn send_queued_now(&mut self, item: String, stop: Option<String>, cx: &mut Context<Self>) {
        let (client, session) = (self.client.clone(), self.session.clone());
        let delivery = self.composer.read(cx).delivery_box().clone();
        self.queue_change(move || {
            if stop.is_none() {
                let outcome = delivery.change(&session, &item, true);
                if !outcome.as_ref().is_err_and(|error| error.status() == Some(404)) { return outcome; }
            }
            client.send_queued_with_stop(&session, &item, stop.as_deref())
        }, "It couldn’t be sent now", cx);
    }

    /// Resume: the queue held by a Stop goes on, its next message now.
    pub fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let (client, session) = (self.client.clone(), self.session.clone());
        self.queue_change(move || client.resume_queue(&session), "The queue couldn’t be resumed", cx);
    }

    #[cfg(feature = "stand-in")]
    pub fn queue_drag_points(&self) -> (gpui::Point<gpui::Pixels>, gpui::Point<gpui::Pixels>) {
        let origin = self.queue_scroll.bounds().origin;
        (origin + gpui::point(px(18.), px(16.)), origin + gpui::point(px(18.), px(48.)))
    }

    fn commit_queue_move(&mut self, change: QueueMove, cx: &mut Context<Self>) {
        if self.queue_move_pending.is_some() { return; }
        self.queue_move_pending = Some(change.clone());
        let (client, session) = (self.client.clone(), self.session.clone());
        let task = cx.background_executor().spawn(async move {
            client.reorder_queue(&session, &change.item, &change.anchor, change.before)
        });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.queue_move_pending = None;
                match result {
                    Ok(_) if this.live => this.queue_failed = None,
                    Ok(queue) => this.take_queue(queue, cx),
                    Err(error) => this.queue_failed = Some(format!("The message couldn’t be moved: {}", kuvo_box::accounts::said(&error))),
                }
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    fn cancel_queue_drag(&mut self, cx: &mut Context<Self>) {
        self.queue_dragging = None;
        self.queue_drag = None;
        cx.notify();
    }

    fn queue_move_at(&self, drag: &QueueDrag, position: gpui::Point<gpui::Pixels>) -> Option<QueueMove> {
        let bounds = self.queue_scroll.bounds();
        if !bounds.contains(&position) { return None; }
        let y = position.y - bounds.top() - self.queue_scroll.offset().y;
        let index = (y / QUEUE_ROW_HEIGHT).floor() as usize;
        let items = self.queue_items();
        let from = items.iter().position(|item| item.id == drag.item && item.can_reorder())?;
        let anchor = items.get(index)?;
        (from != index && anchor.can_reorder()).then(|| QueueMove {
            item: drag.item.clone(), anchor: anchor.id.clone(), before: index < from,
        })
    }

    fn drag_over_queue(&mut self, event: &gpui::DragMoveEvent<QueueDrag>, _: &mut Window, cx: &mut Context<Self>) {
        let drag = event.drag(cx);
        if drag.owner != cx.entity().entity_id() { return; }
        let change = self.queue_move_at(drag, event.event.position);
        if self.queue_drag != change {
            self.queue_drag = change;
            self.queue_drag_motion += 1;
            cx.notify();
        }
    }

    fn keyboard_queue_move(&mut self, id: &str, up: bool, cx: &mut Context<Self>) {
        let items: Vec<_> = self.queue_items().into_iter().filter(|item| item.can_reorder()).collect();
        let Some(at) = items.iter().position(|item| item.id == id) else { return };
        let neighbor = if up { at.checked_sub(1) } else { Some(at + 1) };
        if let Some(anchor) = neighbor.and_then(|index| items.get(index)) {
            self.commit_queue_move(QueueMove { item: id.into(), anchor: anchor.id.clone(), before: up }, cx);
        }
    }

    /// Asks the box to change the queue (`work`), off the UI thread; what the box makes of it comes
    /// with the queue's follow, and a refusal is said over the queue (`failed`, and the box's why).
    fn queue_change(&mut self, work: impl FnOnce() -> kuvo_box::Result<()> + Send + 'static, failed: &'static str, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move { work() });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // (Read again at once where nothing follows it: tests and shots.)
                if !this.live
                    && let Ok(queue) = this.composer.read(cx).delivery_box().queue(&this.session)
                {
                    this.take_queue(queue, cx);
                }
                this.queue_failed = result.err().map(|error| format!("{failed}: {}", kuvo_box::accounts::said(&error)));
                cx.notify();
            })
            .ok();
        }));
    }

    fn follow_project(&mut self, cx: &mut Context<Self>) {
        if !self.live { return; }
        // Losing the folder releases both the watch and the question it supplied.
        let folder = self.composer.read(cx).folder_on_screen().filter(|_| !self.paused);
        if self.asks.read(cx).project_folder() != folder {
            let folder = folder.map(str::to_owned);
            self.asks.update(cx, |card, cx| card.follow_project(folder, false, cx));
        }
    }

    pub fn asks(&self) -> &Entity<AskCard> {
        &self.asks
    }

    /// Whose asks these are, and whether their computer can take an answer.
    fn wire_asks(&mut self, cx: &mut Context<Self>) {
        let away = self.away.as_ref().filter(|away| !away.standby && self.wake.is_none()).map(|away| {
            let name = &away.computer.name;
            let why = match away.last_seen.filter(|_| !away.updating) {
                _ if away.updating => format!("{name} is updating."),
                Some(seen) => format!("{name} hasn’t answered since {}.", crate::time::when(seen, self.now())),
                None => format!("{name} isn’t answering."),
            };
            format!("{why} You can answer once it’s back.")
        });
        let name = self.away.as_ref().map(|away| away.computer.name.clone()).or_else(|| self.computer_name.clone());
        let (id, look) = (self.session.clone(), self.bot.as_ref().and_then(|bot| bot.look.clone()));
        let bars = self.bars.clone();
        self.asks.update(cx, |card, cx| {
            card.opens(move |session, window, cx| bars.update(cx, |bars, cx| bars.open(session, None, window, cx)));
            card.on_computer(name, away, cx);
            card.set_asker(look.map(|look| crate::ask_card::Asker { name: None, face: Some(Rc::new(move |size| crate::areas::bot_face(&id, &look, size))) }));
        });
    }

    /// What the box says it waits on you for: a card over the composer while anything does.
    pub fn take_asks(&mut self, asks: Asks, cx: &mut Context<Self>) {
        // (Some couldn't be read: said over the composer, with those that could still there.)
        self.asks_failed = asks.unreadable.clone();
        self.undos = Rc::new(asks.undos.iter().map(|undo| (undo.id.clone(), undo.clone())).collect());
        self.asks.update(cx, |card, cx| card.take(asks, cx));
        // What came of a proposal gives its place to its card while that's open again.
        for (ix, entry) in self.entries.iter().enumerate() {
            if matches!(entry, Entry::Proposed { .. } | Entry::Changed { .. }) { self.list.changed(ix); }
        }
        // The step it waits on shows while it does: the newest steps drawn again.
        if let Some(ix) = self.entries.iter().rposition(|entry| matches!(entry, Entry::Steps { .. })) {
            self.list.changed(ix);
        }
        self.working_changed(cx);
        cx.notify();
    }

    /// A proposal turned down, open again: its card comes with what's asked.
    fn propose_again(&mut self, id: &str, cx: &mut Context<Self>) {
        self.answer_record(id, kuvo_box::asks::Answer::again(), cx);
    }

    /// Takes back what an agent did at once: its line then says how it is again.
    fn take_back(&mut self, id: &str, restore: bool, cx: &mut Context<Self>) {
        use kuvo_box::asks::Answer;
        self.answer_record(id, if restore { Answer::Again { answer: "restore" } } else { Answer::undo() }, cx);
    }

    /// Puts what an agent offered on a card, over the message box.
    fn see_offer(&mut self, id: &str, cx: &mut Context<Self>) {
        self.answer_record(id, kuvo_box::asks::Answer::show(), cx);
    }

    fn answer_record(&mut self, id: &str, answer: kuvo_box::asks::Answer, cx: &mut Context<Self>) {
        if self.reopening.is_some() {
            return;
        }
        self.reopening = Some(id.to_owned());
        Rc::make_mut(&mut self.reopen_failed).remove(id);
        self.record_changed(id);
        let (client, session, id) = (self.client.clone(), self.session.clone(), id.to_owned());
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let (session, asked) = (session, id.clone());
            let result = cx.background_executor().spawn(async move { client.answer_ask(&session, &asked, &answer) }).await;
            this.update(cx, |this, cx| {
                this.reopening = None;
                match result {
                    Err(error) => { Rc::make_mut(&mut this.reopen_failed).insert(id.clone(), error.to_string()); }
                    // (Its box says so too, a moment later: no second press meanwhile.)
                    Ok(_) => { Rc::make_mut(&mut this.undos).remove(&id); }
                }
                this.record_changed(&id);
                cx.notify();
            }).ok();
        }));
        cx.notify();
    }

    /// Your answer in message `id`, asked again over the message box with what you picked.
    pub fn change_answer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.entries.iter().find_map(|entry| match entry {
            Entry::Message(message) if message.id() == id => match &**message {
                Message::User(user) => user.your_answer()?.change,
                _ => None,
            },
            _ => None,
        });
        let Some(question) = question else { return };
        self.asks.update(cx, |card, cx| card.change(*question, window, cx));
        cx.notify();
    }

    fn record_changed(&mut self, id: &str) {
        if let Some(ix) = self.entries.iter().position(|entry| matches!(entry, Entry::Proposed { record, .. } | Entry::Changed { record, .. } if record.id == id)) {
            self.list.changed(ix);
        }
    }

    fn follow_messages(&mut self, cx: &mut Context<Self>) {
        let follow = self.nearest.clone().folded_commands().follow_conversation_on(&self.session, self.edit_computer.as_deref(), Timing::default());
        self.take_from(follow.updates().clone(), cx);
        self.follow = Some(Rc::new(follow));
    }

    /// The user opened it (or asked for it again): where nothing of it is kept here and its
    /// computer sleeps, that's woken for it, once. One that opens by itself, as the window does
    /// again where it was, wakes nothing.
    pub(crate) fn opened_by_user(&mut self, cx: &mut Context<Self>) {
        self.asked_for = true;
        self.wake_to_read(cx);
    }

    fn wake_to_read(&mut self, cx: &mut Context<Self>) {
        let Some(away) = &self.away else {
            // (Read now, or not said yet: only what was read has nothing left to wake for.)
            self.asked_for &= !self.read;
            return;
        };
        if !away.missing {
            self.asked_for = false;
            return;
        }
        // (Away, its box may not say yet that it sleeps: it's asked for until that's known.)
        if !away.standby || !std::mem::take(&mut self.asked_for) {
            return;
        }
        let there = self.nearest.peer_for_owner(&away.computer.id, &away.computer.name);
        // (How it goes, and its Try Again, are said by this computer's box with the conversation.)
        cx.spawn(async move |_, _| {
            // (That box's word counts: the app's list of computers may not have come yet.)
            let _ = there.wake_from_standby().await;
        })
        .detach();
    }

    fn retry_button(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        div().debug_selector(|| "conversation-retry".into()).flex_none()
            .child(Button::new("conversation-retry", "Retry").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.problem = None;
                    view.cached = true;
                    view.away = None;
                    view.asked_for = true;
                    view.show_away_line(cx);
                    view.follow_messages(cx);
                    cx.notify();
                }).ok();
            })).into_any_element()
    }

    /// Shows what a follow of it says, as it says it (`updates` keeps only its newest).
    fn take_from(&mut self, updates: async_channel::Receiver<ConversationUpdate>, cx: &mut Context<Self>) {
        self._follow_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let Ok(printing) = this.update(cx, |this, cx| {
                    this.take(update, cx);
                    this.printing && this.catch_up.is_none()
                }) else {
                    break;
                };
                // While a command prints, what it prints is drawn again at most ten times a
                // second: the follow keeps only its newest, taken next.
                if printing {
                    cx.background_executor().timer(PRINTING_EVERY).await;
                }
            }
            let _ = this.update(cx, |this, cx| this.finish_catch_up(true, cx));
        }));
    }

    /// Reads it again at once from `nearest`, as its follow would (for tests and pictures).
    #[cfg(feature = "stand-in")]
    pub fn read_again_now(&mut self, nearest: &BoxClient, cx: &mut Context<Self>) {
        let Ok(read) = read_now(nearest, &self.session) else { return };
        self.take(ConversationUpdate::Conversation(read), cx);
    }

    pub(crate) fn set_moves(&mut self, moves: Entity<crate::moves::MovesView>, cx: &mut Context<Self>) {
        let drawn = cx.observe(&moves, |_, _, cx| cx.notify());
        self.moves = Some((moves, drawn));
    }

    /// Shows what `updates` say from now on, as a follow of it would (for tests).
    #[cfg(feature = "stand-in")]
    pub fn follow_from(&mut self, updates: async_channel::Receiver<ConversationUpdate>, cx: &mut Context<Self>) {
        self.take_from(updates, cx);
    }

    /// What the box's follow says, shown.
    pub fn take(&mut self, update: ConversationUpdate, cx: &mut Context<Self>) {
        if let Some(pending) = &mut self.catch_up {
            match update {
                ConversationUpdate::Conversation(chat) if chat.away.is_none() => {
                    // Keep live words on the old page for a partial release.
                    // Only a new page mark can satisfy the resumed read.
                    if !chat.cached && pending.transcript.as_ref().is_none_or(|last| last.page_read <= chat.page_read) {
                        pending.transcript = Some(chat);
                        self.finish_catch_up(false, cx);
                    }
                    return;
                }
                _ => self.finish_catch_up(true, cx),
            }
        }
        match update {
            ConversationUpdate::Conversation(conversation) => {
                let current = !conversation.cached && conversation.away.is_none();
                let first = !self.read && current;
                let returned = current && (self.cached || self.problem.is_some());
                let before = self.before();
                self.cached = !current;
                if current || conversation.away.is_some() {
                    self.problem = None;
                    self.connection_lost = false;
                }
                self.away = conversation.away.clone();
                self.wake = conversation.wake.clone().filter(|_| conversation.away.is_some());
                let (computer, wake) = (self.away.as_ref().map(|away| away.computer.id.clone()), self.wake.clone());
                self.waking.update(cx, |waking, cx| waking.set(computer, wake, cx));
                self.wake_to_read(cx);
                let project = conversation.project.clone();
                let landing = conversation.landing.clone();
                self.project_place.update(cx, |place, cx| {
                    place.set(project, cx);
                    place.set_landing(landing, cx);
                });
                self.show_away_line(cx);
                // A page that couldn't be read is said until Try Again, or until there's another
                // way back (another page came), so a run streaming meanwhile doesn't ask again.
                if self.back.is_none() && self.earlier != conversation.earlier {
                    self.earlier_failed = None;
                }
                // (Its computer is back: what couldn't be read meanwhile is read by itself.)
                if returned && self.earlier_failed.take().is_some() {
                    self.asked_earlier.take();
                }
                if returned {
                    self.try_stretch_again(cx);
                }
                let (running, turn, place) = (conversation.running, conversation.turn.clone(), conversation.place);
                let told = conversation.messages.len();
                if current {
                    self.bars.update(cx, |bars, cx| bars.conversation_changed(place, running, told, cx));
                }
                // The box's models (or this conversation's model) changed since: read again.
                let models_changed = conversation.models_changed;
                let read_models = self.models_changed.is_some_and(|seen| seen != models_changed);
                self.models_changed = Some(models_changed);
                self.read = true;
                // Yours on their way that it has now: its copy takes their place (keeping the files
                // sent with it shown, where its copy came without them).
                self.received.clear();
                let mut has: HashMap<&str, bool> = conversation
                    .messages
                    .iter()
                    .map(|message| {
                        if matches!(message, Message::User(_) | Message::Synthetic(_)) {
                            self.received.insert(message.id().to_owned());
                        }
                        let carries = match message {
                            Message::User(user) => !user.files.is_empty() || !user.parts().paths.is_empty(),
                            _ => true,
                        };
                        (message.id(), carries)
                    })
                    .collect();
                for alias in conversation.delivery_aliases() {
                    self.received.insert(alias.to_owned());
                    has.insert(alias, true);
                }
                let read = conversation.page_read.filter(|_| current);
                let gone = self.waiting.transcript(read, &self.received);
                if self.waiting.unconfirmed().is_none() { self.confirmation = None; }
                let handed = Self::omit_arrived(&mut self.queue, |id| has.contains_key(id) || gone.iter().any(|key| key == id));
                self.composer.update(cx, |composer, cx| {
                    for id in gone { composer.let_go(&id, cx); }
                    composer.arrived(|id| has.get(id).copied(), cx);
                    if handed {
                        composer.take_delivery_line(self.queue.delivery_line.clone(), cx);
                    }
                });
                if handed {
                    self.tell_has_queue(cx);
                }
                let lands = self.entries.iter().any(|entry| matches!(entry, Entry::Outgoing { id, .. } if self.received.contains(id)));
                let was_running = std::mem::replace(&mut self.running, running);
                let well = conversation.ended_well();
                self.alone.unasked = conversation.unasked();
                self.alone.why = conversation.why().map(|why| why.to_owned().into());
                self.alone.rested |= current && !running;
                self.note_unheard(cx);
                self.show_conversation(conversation, cx);
                self.act_since(before, was_running.then_some(well), lands, cx);
                self.composer.update(cx, |composer, cx| {
                    if current {
                        composer.set_running(running, cx);
                        composer.set_turn(turn);
                        composer.set_place(place, cx);
                    }
                    // The model list can change while the transcript is a saved copy.
                    // Ask its computer separately so a failed read retires the old choices.
                    if read_models || returned || first && composer.reads() {
                        composer.read_models(cx);
                    }
                    if current && (returned || composer.reads() && (first || read_models)) {
                        composer.read_approval(cx);
                        composer.read_context(cx);
                    }
                });
            }
            ConversationUpdate::Failed(error) => {
                self.cached = self.read;
                self.connection_lost = error.not_now() && error.refusal().is_none_or(|r| r.action.is_none());
                self.show_away_line(cx);
                match error.refusal() {
                    // Its coding agents restarting: not an error. What's shown stays (and a line
                    // about them goes), as it's read again.
                    Some(refusal) if refusal.agents_restarting() => {
                        if matches!(self.problem, Some(Problem::Failed(..))) {
                            self.problem = None;
                            self.composer.update(cx, |composer, cx| composer.set_place_failed(None, cx));
                        }
                    }
                    // Else the box's words as they are, with what it offers to do about it.
                    Some(refusal) => self.problem = Some(Problem::Failed(refusal.message.clone(), refusal.action.clone())),
                    None if self.cached => self.problem = Some(Problem::Failed("Couldn’t check for new messages.".into(), None)),
                    None => self.problem = Some(Problem::Failed(error.to_string(), None)),
                }
                self.note_unheard(cx);
                // (Where it runs not found yet: the picker says why, not that it's being found.)
                if let Some(Problem::Failed(words, _)) = &self.problem {
                    let words = words.clone();
                    self.composer.update(cx, |composer, cx| composer.set_place_failed(Some(words), cx));
                }
            }
            ConversationUpdate::Gone(refusal) => {
                self.connection_lost = false;
                let words = refusal.message.clone();
                self.problem = Some(Problem::Gone(refusal.message));
                self.composer.update(cx, |composer, cx| {
                    composer.set_running(false, cx);
                    composer.set_turn(None);
                    composer.set_place_failed(Some(words), cx);
                });
            }
            ConversationUpdate::EarlierFailed(error) => {
                self.earlier_failed = Some(error.to_string());
                self.start_changed();
            }
        }
        cx.notify();
    }

    /// `conversation`'s messages, all it holds of them, as the rows shown.
    fn show_rows_of(&mut self, conversation: kuvo_box::messages::Conversation, cx: &mut Context<Self>) {
        self.earlier = conversation.earlier.clone();
        self.message_ids = conversation.messages.iter().map(|message| message.id().to_owned()).collect();
        self.settled = find::settled(&conversation);
        let (rows, revisions) = if self.bot.is_some() { entries::bot_entries(conversation) } else { entries::entries(conversation) };
        self.note_line(&rows, &revisions);
        let (mut rows, mut revisions) = self.with_outgoing(rows, revisions, cx);
        self.quiet_line(&mut rows, &mut revisions, cx);
        self.show(rows, revisions, cx);
        self.failed_integrations.clear();
        for entry in &self.entries {
            let Entry::Steps { items, .. } = entry else { continue };
            for (step, n) in items {
                let content = &step.content[*n];
                if let Content::Tool { integration: Some(id), id: call, .. } = content && entries::step_failed(content) {
                    self.failed_integrations.insert(id.clone(), call.clone());
                }
            }
        }
        self.edit_sent_read(cx);
        self.keep_asks_open(cx);
        self.note_printing();
        self.follow_outputs(cx);
        self.note_sent(cx);
        self.find_pictures();
        self.read_pictures(cx);
        self.find_shown_files();
        self.read_shown_files(cx);
        self.open_panel_shows(cx);
    }

    /// The list made to show `new`, keeping the reader's place: rows put ahead (an earlier page)
    /// go above where they are, rows that changed are measured again, and new ones added at the
    /// end, which the list follows while the reader's at the bottom.
    fn show(&mut self, new: Vec<Entry>, revisions: Vec<u64>, cx: &mut Context<Self>) {
        self.show_rows(new, revisions);
        self.reveal_now(cx);
    }

    /// Message `message` brought into view: the row of yours, or of the agent's words or steps, it's
    /// in; once it's loaded, if it isn't yet (a conversation still opening), read with what's round it
    /// where it’s older than what’s kept. One that’s gone leaves the conversation
    /// where it opens.
    pub fn reveal_message(&mut self, message: &str, cx: &mut Context<Self>) {
        self.list.request_reveal(message.to_owned(), px(0.));
        self.reveal_now(cx);
        cx.notify();
    }

    pub(crate) fn is_read(&self) -> bool {
        self.read
    }

    /// Whether it was read, or says why it can't be.
    pub(crate) fn has_answered(&self) -> bool {
        self.read || self.problem.is_some() || self.away.is_some()
    }

    /// Follows its computer no more: what's drawn stays, while it's read from another.
    pub(crate) fn stay_as_shown(&mut self) {
        self.follow = None;
        self._follow_task = None;
        self.live = false;
        self.hide = None;
        self.stop_details();
    }

    /// Where it's read up to (none: at its latest, following it), as the window keeps it to open
    /// there again; what's still to be brought into view, until it is.
    pub fn read_at(&self) -> Option<crate::yours::ReadAt> {
        if let Some((row, offset)) = self.list.pending_reveal() {
            return Some(crate::yours::ReadAt { row, offset: f32::from(offset) });
        }
        if self.entries.is_empty() || self.list.is_following() {
            return None;
        }
        let top = self.list.list_state().logical_scroll_top();
        let entry = self.entries.get(top.item_ix)?;
        Some(crate::yours::ReadAt { row: entry.key().to_owned(), offset: f32::from(top.offset_in_item) })
    }

    /// Scrolled to where it was read up to (`Self::read_at`), once that row is here; one that
    /// never comes (older than what's read) leaves it at its latest.
    pub fn read_from(&mut self, at: &crate::yours::ReadAt, cx: &mut Context<Self>) {
        self.list.request_reveal(at.row.clone(), px(at.offset.max(0.)));
        self.reveal_now(cx);
        cx.notify();
    }

    fn reveal_now(&mut self, cx: &mut Context<Self>) {
        let Some((asked, _)) = self.list.pending_reveal() else { return };
        let message = asked.as_str();
        let Some(ix) = self.entries.iter().position(|entry| entry.key() == message || match entry {
            Entry::Words { step, .. } | Entry::Sent { step, .. } => step.id == message,
            Entry::Steps { items, .. } => items.iter().any(|(step, _)| step.id == message),
            _ => false,
        }) else {
            // Not among those kept: gone to, wherever it is. (One here that shows nothing is as near
            // as it gets.)
            let message = stretch::message_of(message);
            if self.message_ids.iter().any(|id| id == message) {
                self.list.forget_reveal();
            } else {
                self.go_to(message.to_owned(), cx);
            }
            return;
        };
        self.list.reveal_at(ix);
    }

    fn show_rows(&mut self, new: Vec<Entry>, revisions: Vec<u64>) {
        let lines = self.open_lines();
        // (An earlier page brought the start of a turn whose steps are open: known by that now.)
        for (was, did) in self.entries.iter().filter_map(Entry::line).filter(|(was, _)| self.open.contains(&Fold::Turn((*was).to_owned()))).map(|(was, did)| (was.to_owned(), did.clone())).collect::<Vec<_>>() {
            let Some((step, n)) = did.get(0) else { continue };
            let turn = new.iter().filter_map(Entry::line).find(|(_, did)| did.position(&step.id, n).is_some()).map(|(turn, _)| turn.to_owned());
            if let Some(turn) = turn.filter(|turn| *turn != was) {
                for fold in [Fold::Turn, Fold::Earlier] {
                    if self.open.remove(&fold(was.clone())) {
                        self.open.insert(fold(turn.clone()));
                    }
                }
            }
        }
        // A finished turn's count occupies the very same line.
        let was_working = matches!(self.entries.last(), Some(Entry::Working(_)));
        // (And where nothing is left, nothing slides.)
        let occupied = matches!(new.last(), None | Some(Entry::Working(_) | Entry::Count(_)));
        self.working_room.update(was_working, occupied);
        let old = std::mem::replace(&mut self.entries, new);
        let old_revisions = std::mem::replace(&mut self.revisions, revisions);
        if let Some(search) = &mut self.search { search.invalidate(); }
        self.selection.set_rows(self.entries.iter().map(Entry::key));
        // The paging control belongs to the page it precedes. When that page
        // changes, leave the reader on the first message under the old control.
        let page_changed = matches!(old.first(), Some(Entry::Earlier))
            && (!matches!(self.entries.first(), Some(Entry::Earlier)) || old.get(1).map(Entry::key) != self.entries.get(1).map(Entry::key));
        if page_changed {
            self.list.list_state().splice(0..1, 0);
        }
        let start = usize::from(page_changed);
        self.list.sync_rows(&old[start..], &self.entries, Entry::key, |before, after| {
            let before = start + before;
            old_revisions[before] != self.revisions[after]
                || matches!(old[before], Entry::Working(_) | Entry::Count(_) | Entry::Outgoing { .. }) && old[before] != self.entries[after]
                || old[before].layout() != self.entries[after].layout()
        });
        self.keep_lines(lines);
    }

    /// The lines with their steps open in what's laid out, away from the latest (where the list
    /// keeps to its end by itself).
    fn open_lines(&self) -> Vec<OpenLine> {
        self.entries.iter().enumerate().filter_map(|(ix, entry)| {
            let (turn, did) = entry.line()?;
            if !self.open.contains(&Fold::Turn(turn.to_owned())) {
                return None;
            }
            let place = self.list.place(ix)?;
            let step = |at: usize| did.get(at).map(|(step, n)| (step.id.clone(), n));
            Some(OpenLine { key: entry.key().to_owned(), first: step(0), shown: step(did.first_shown(turn, &self.open)), count: did.len(), place })
        }).collect()
    }

    /// As a turn's opened steps change, its line in view stays where it is: steps join next to it,
    /// earlier ones as they're read go on top, and the working line gives its place to the count.
    /// Further up among the steps the reader's place is theirs, and none of them goes.
    fn keep_lines(&mut self, lines: Vec<OpenLine>) {
        // (Under the line, its row has the gap to the next one.)
        let height = self.list.shown_height();
        for line in lines.into_iter().filter(|line| line.place.start < height) {
            let Some((ix, entry)) = self.entries.iter().enumerate().find(|(_, entry)| entry.line().is_some_and(|(_, did)| match &line.first {
                Some((step, n)) => did.position(step, *n).is_some(),
                None => entry.key() == line.key,
            })) else { continue };
            let Some((_, did)) = entry.line() else { continue };
            let first = did.get(0).map(|(step, n)| (step.id.as_str(), n));
            let grew_before = first != line.first.as_ref().map(|(step, n)| (step.as_str(), *n));
            let joined = did.len() != line.count;
            if grew_before || entry.key() != line.key || joined && line.place.end - space::S5 <= height + px(1.) {
                self.list.hold_at(ix, line.place.end);
                return;
            }
            if joined && let Some((step, n)) = line.shown {
                self.open.insert(Fold::From(step, n));
            }
        }
    }

    /// The pictures a row shows: a message of yours carried, a step brought to show you or wrote
    /// in its words, and those a step opened (`open`) brought back for itself.
    fn pictures_of(entry: &Entry, open: &HashSet<Fold>, kept: &HashMap<String, Vec<Picture>>) -> Vec<Picture> {
        match entry {
            // Yours on its way: what you sent, from here.
            Entry::Outgoing { pictures, .. } => pictures.clone(),
            Entry::Message(message) => match &**message {
                // (Its copy came without its files: what you sent from here, meanwhile.)
                Message::User(user) => {
                    let carried = kuvo_box::pictures::of_user(user);
                    if carried.is_empty() { kept.get(&user.id).cloned().unwrap_or_default() } else { carried }
                }
                Message::Assistant(step) => step
                    .content
                    .iter()
                    .enumerate()
                    .flat_map(|(n, content)| match content {
                        Content::Tool { name, state, .. } => {
                            let at = format!("{}:{n}", step.id);
                            let mut all = kuvo_box::pictures::of_step(&at, name, state);
                            if open.contains(&Fold::Step(step.id.clone(), n)) {
                                all.extend(kuvo_box::pictures::of_step_own(&at, name, state));
                            }
                            all
                        }
                        Content::Text(text) => pictures::in_words(&step.id, n, text),
                        _ => Vec::new(),
                    })
                    .collect(),
                _ => Vec::new(),
            },
            Entry::Words { step, parts, .. } => parts
                .iter()
                .flat_map(|n| match &step.content[*n] {
                    Content::Text(text) => pictures::in_words(&step.id, *n, text),
                    _ => Vec::new(),
                })
                .collect(),
            // (What an opened step brought back for itself is where the step is: among those its
            // turn's line opens, or in the chat, the one its turn ended on.)
            Entry::Steps { items, turn, ended_on, .. } => items
                .iter()
                .enumerate()
                .flat_map(|(at, (step, n))| match &step.content[*n] {
                    Content::Tool { name, state, .. } => {
                        let id = format!("{}:{n}", step.id);
                        let mut all = kuvo_box::pictures::of_step(&id, name, state);
                        if *ended_on == Some(at) && !open.contains(&Fold::Turn(turn.clone())) && open.contains(&Fold::Step(step.id.clone(), *n)) {
                            all.extend(kuvo_box::pictures::of_step_own(&id, name, state));
                        }
                        all
                    }
                    _ => Vec::new(),
                })
                .collect(),
            Entry::Count(_) | Entry::Working(_) => entry
                .line()
                .filter(|(turn, _)| open.contains(&Fold::Turn((*turn).to_owned())))
                .into_iter()
                .flat_map(|(_, did)| did.iter())
                .flat_map(|(step, n)| match &step.content[n] {
                    Content::Tool { name, state, .. } if open.contains(&Fold::Step(step.id.clone(), n)) => kuvo_box::pictures::of_step_own(&format!("{}:{n}", step.id), name, state),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Every picture it shows, in order: what one opened goes among.
    pub fn all_pictures(&self) -> Vec<Picture> {
        self.entries.iter().filter_map(|entry| self.row_pictures.get(entry.key())).flat_map(|(_, _, pictures)| pictures.iter().cloned()).collect()
    }

    /// Each row's pictures found again where it changed (or a step of it was opened or closed).
    fn find_pictures(&mut self) {
        let mut found = HashMap::new();
        for (entry, revision) in self.entries.iter().zip(&self.revisions) {
            if !matches!(entry, Entry::Message(_) | Entry::Words { .. } | Entry::Steps { .. } | Entry::Count(_) | Entry::Working(_) | Entry::Outgoing { .. }) {
                continue;
            }
            let key = entry.key().to_owned();
            // (Which of its steps are opened, as a step opened shows what it brought back.)
            let opened: Vec<(String, usize)> = self.open.iter().filter_map(|fold| match fold {
                Fold::Step(step, n) if entry.holds(fold) => Some((step.clone(), *n)),
                Fold::Turn(turn) if entry.holds(fold) => Some((turn.clone(), usize::MAX)),
                _ => None,
            }).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
            // (Every turn's working line is known by the same key.)
            let kept = self.row_pictures.remove(&key).filter(|(was, folds, _)| was == revision && *folds == opened && !matches!(entry, Entry::Working(_)));
            let row = kept.unwrap_or_else(|| (*revision, opened, Self::pictures_of(entry, &self.open, &self.sent_pictures)));
            found.insert(key, row);
        }
        // A folded step still belongs to its row. Only discard its read when the row
        // leaves the loaded pages. A picture can also move between rows as a turn ends.
        if !self.row_pictures.is_empty() && !self.read_from.is_empty() {
            for (row, (_, _, pictures)) in &found {
                for picture in pictures {
                    if let Some(PictureRead { owner: PictureOwner::Row(was), .. }) = self.read_from.get_mut(&picture.id) && was != row {
                        was.clone_from(row);
                    }
                }
            }
            self.read_from.retain(|_, read| match &read.owner {
                PictureOwner::Row(row) => found.contains_key(row),
                PictureOwner::Step(step) => self.message_ids.contains(step),
            });
            self.pictures.retain(|id, read| {
                if self.read_from.contains_key(id) {
                    return true;
                }
                if let Read::Shown { width, height, .. } | Read::Rereading { width, height } = read {
                    self.picture_sizes.insert(id.clone(), (*width, *height));
                }
                false
            });
        }
        self.row_pictures = found;
    }

    /// The rows showing picture `id`, drawn again (it was read, or is read again).
    fn picture_changed(&self, id: &str) {
        for (ix, entry) in self.entries.iter().enumerate() {
            if self.row_pictures.get(entry.key()).is_some_and(|(_, _, pictures)| pictures.iter().any(|picture| picture.id == id)) {
                self.list.changed(ix);
            }
        }
    }

    /// Reads the pictures shown that aren't read yet, each once, off the UI thread: from the
    /// message, or from the computer the conversation runs on. Their rows are drawn again as they come.
    fn read_pictures(&mut self, cx: &mut Context<Self>) {
        self.read_sent_files(cx);
        self.read_whole_pictures(cx);
    }

    /// The pictures of messages of yours that sit on this conversation's computer.
    fn sent_pictures_there(&self) -> impl Iterator<Item = (String, PathBuf)> {
        self.entries.iter()
            .filter(|entry| matches!(entry, Entry::Outgoing { .. }) || matches!(entry, Entry::Message(message) if matches!(&**message, Message::User(_))))
            .filter_map(|entry| self.row_pictures.get(entry.key()))
            .flat_map(|(_, _, pictures)| pictures.iter())
            .filter_map(|picture| Some((picture.id.clone(), crate::composer::tiles::sent_path(picture)?)))
    }

    /// (Not those whose tiles are drawn from their box's small pictures.)
    fn read_whole_pictures(&mut self, cx: &mut Context<Self>) {
        let small: HashSet<String> = {
            let previews = self.composer.read(cx).previews().read(cx);
            self.sent_pictures_there().filter(|(_, path)| previews.has_small(&self.client, path)).map(|(id, _)| id).collect()
        };
        let rows = self.entries.iter().filter_map(|entry| self.row_pictures.get_key_value(entry.key()));
        for (row, opened, picture) in rows.flat_map(|(row, (_, opened, pictures))| pictures.iter().map(move |picture| (row, opened, picture))) {
            let key = &picture.id;
            if small.contains(key) {
                continue;
            }
            let moved = self.read_from.get(key).is_some_and(|was| !pictures::same_place(&was.source, &picture.source));
            if self.pictures.contains_key(key) && !moved {
                continue;
            }
            // One read from elsewhere stays shown until the new read succeeds. Replacing
            // the task cancels the old read, so it cannot put an old picture back.
            if !moved {
                let reading = match self.picture_sizes.remove(key) {
                    Some((width, height)) => Read::Rereading { width, height },
                    None => Read::Reading,
                };
                self.pictures.insert(key.clone(), reading);
            }
            let (client, source) = (self.client.clone(), picture.source.clone());
            let task = cx.background_executor().spawn(async move { pictures::read(&client, &source) });
            let id = key.clone();
            let task = cx.spawn(async move |this, cx| {
                let read = task.await;
                this.update(cx, |this, cx| {
                    let keeps = matches!(read, Read::Failed { .. } | Read::Missing) && matches!(this.pictures.get(&id), Some(Read::Shown { .. }));
                    if !keeps {
                        this.pictures.insert(id.clone(), read);
                        this.picture_changed(&id);
                        cx.notify();
                    }
                })
                .ok();
            });
            // of_step_own numbers its pictures after the step and content index.
            let owner = match opened.iter().find(|(step, n)| *n != usize::MAX && key.starts_with(&format!("{step}:{n}-"))) {
                Some((step, _)) => PictureOwner::Step(step.clone()),
                None => PictureOwner::Row(row.clone()),
            };
            self.read_from.insert(key.clone(), PictureRead { owner, source: picture.source.clone(), _task: task });
        }
    }

    /// Their rows drawn again with the tiles their boxes said.
    fn sent_tiles_changed(&mut self, cx: &mut Context<Self>) {
        self.read_whole_pictures(cx);
        for (ix, entry) in self.entries.iter().enumerate() {
            let carries = match entry {
                Entry::Message(message) => matches!(&**message, Message::User(user) if kuvo_box::attachments::of_message(user).carried.iter().any(|each| matches!(each.how, kuvo_box::attachments::How::Path(_) | kuvo_box::attachments::How::Picture(_)))),
                Entry::Outgoing { files, .. } => files.iter().any(|each| matches!(each.how, kuvo_box::attachments::How::Here(_) | kuvo_box::attachments::How::Picture(_))),
                _ => false,
            };
            if carries {
                self.list.changed(ix);
            }
        }
        cx.notify();
    }

    /// The tiles of the files your messages carry that sit on this conversation's computer, asked of
    /// its box once each.
    fn read_sent_files(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Message(message) => match &**message {
                    Message::User(user) => Some(kuvo_box::attachments::of_message(user).carried),
                    _ => None,
                },
                _ => None,
            })
            .flatten()
            .filter_map(|each| match each.how {
                kuvo_box::attachments::How::Path(path) => Some(PathBuf::from(path)),
                _ => None,
            })
            .chain({
                let previews = self.composer.read(cx).previews().read(cx);
                self.sent_pictures_there().map(|(_, path)| path).filter(|path| previews.has_small(&self.client, path)).collect::<Vec<_>>()
            })
            .collect();
        if paths.is_empty() {
            return;
        }
        let (previews, client) = (self.composer.read(cx).previews().clone(), self.client.clone());
        previews.update(cx, |previews, cx| previews.read_new(&client, paths, cx));
    }

    /// Reads a picture that couldn't be read again (Try Again), by its source's key.
    pub fn read_picture_again(&mut self, key: &str, cx: &mut Context<Self>) {
        if matches!(self.pictures.get(key), Some(Read::Failed { .. } | Read::Missing)) {
            self.pictures.remove(key);
            self.read_pictures(cx);
            self.picture_changed(key);
            cx.notify();
        }
    }

    /// Completed `kuvo_show_file` calls in `entry`, extracted via `kuvo_box::shown_files::of_step`.
    fn shown_files_of(&self, entry: &Entry) -> Vec<kuvo_box::shown_files::ShownFile> {
        let computer = self.computer_key.as_deref();
        match entry {
            Entry::Message(message) => match &**message {
                Message::Assistant(step) => kuvo_box::shown_files::of_step(step)
                    .into_iter()
                    .map(|file| file.in_conversation(&self.session, computer))
                    .collect(),
                _ => Vec::new(),
            },
            Entry::Steps { items, .. } => {
                // One Step can be split across multiple Entry::Steps rows; extract once per step
                // and keep only the items that belong to this row, in row order.
                let mut by_step: HashMap<&str, HashMap<String, kuvo_box::shown_files::ShownFile>> = HashMap::new();
                for (step, _) in items {
                    by_step.entry(step.id.as_str()).or_insert_with(|| {
                        kuvo_box::shown_files::of_step(step)
                            .into_iter()
                            .map(|file| (file.id.clone(), file.in_conversation(&self.session, computer)))
                            .collect()
                    });
                }
                items
                    .iter()
                    .filter_map(|(step, n)| {
                        let id = format!("{}:{n}-shown", step.id);
                        by_step.get(step.id.as_str())?.get(&id).cloned()
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Extracts each row's shown files whenever its revision changes.
    fn find_shown_files(&mut self) {
        let mut found = HashMap::new();
        for (entry, revision) in self.entries.iter().zip(&self.revisions) {
            if !matches!(entry, Entry::Message(_) | Entry::Steps { .. }) {
                continue;
            }
            let key = entry.key().to_owned();
            let kept = self.row_shown_files.remove(&key).filter(|(was, _)| was == revision);
            let row = kept.unwrap_or_else(|| (*revision, self.shown_files_of(entry)));
            found.insert(key, row);
        }
        self.row_shown_files = found;
    }

    /// Marks rows containing shown file `id` dirty so the chat list re-renders them.
    fn shown_file_changed(&self, id: &str) {
        for (ix, entry) in self.entries.iter().enumerate() {
            if self
                .row_shown_files
                .get(entry.key())
                .is_some_and(|(_, files)| files.iter().any(|file| file.id == id))
            {
                self.list.changed(ix);
            }
        }
    }

    /// Fetches `file_info` metadata off the UI thread for non-picture shown files not yet fetched.
    /// (Picture shown files are fetched by `read_pictures` via `file_bytes`.)
    fn read_shown_files(&mut self, cx: &mut Context<Self>) {
        let pending: Vec<(String, String)> = self
            .entries
            .iter()
            .filter_map(|entry| self.row_shown_files.get(entry.key()))
            .flat_map(|(_, files)| files.iter())
            .filter(|file| file.kind != kuvo_box::shown_files::FileKind::Picture)
            .filter(|file| !self.shown_info.contains_key(&file.id))
            .map(|file| (file.id.clone(), file.uri.clone()))
            .collect();
        for (id, uri) in pending {
            self.shown_info.insert(id.clone(), crate::shown_files::InfoRead::Loading);
            let client = self.client.clone();
            let task = cx.background_executor().spawn(async move { crate::shown_files::read_info(&client, &uri) });
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(cx.spawn(async move |this, cx| {
                let info = task.await;
                this.update(cx, |this, cx| {
                    this.shown_info.insert(id.clone(), info);
                    this.shown_file_changed(&id);
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    /// Opens shown file `id` via `open_shown::open_shown_file` off the UI thread.
    pub fn open_shown_file(&mut self, id: &str, cx: &mut Context<Self>) {
        if matches!(self.shown_open.get(id), Some(crate::shown_files::OpenState::Opening)) {
            return;
        }
        let Some(shown) = self
            .row_shown_files
            .values()
            .flat_map(|(_, files)| files.iter())
            .find(|file| file.id == id)
            .cloned()
        else {
            return;
        };
        let shown = shown.in_conversation(&self.session, self.computer_key.as_deref());
        let id = id.to_owned();
        self.shown_open.insert(id.clone(), crate::shown_files::OpenState::Opening);
        self.shown_file_changed(&id);
        cx.notify();
        let client = self.client.clone();
        let task = cx.background_executor().spawn(async move { crate::open_shown::open_shown_file(&client, &shown) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.shown_open.remove(&id);
                    }
                    Err(crate::open_shown::OpenShownError::Box(kuvo_box::Error::NotFound)) => {
                        this.shown_info.insert(id.clone(), crate::shown_files::InfoRead::Missing);
                        this.shown_open.insert(id.clone(), crate::shown_files::OpenState::Missing);
                    }
                    Err(error) => {
                        this.shown_open.insert(id.clone(), crate::shown_files::OpenState::Failed(error.to_string()));
                    }
                }
                this.shown_file_changed(&id);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Opens a file one of yours carried (its tile), by its full path on this conversation's
    /// computer, as a file its agent showed opens: in its app here, a copy of it from another
    /// computer, or shown in its folder where opening could run it.
    pub fn open_sent_file(&mut self, path: &str, uri: Option<&str>, cx: &mut Context<Self>) {
        let shown = kuvo_box::attachments::sent_file(path, uri).in_conversation(&self.session, self.computer_key.as_deref());
        let client = self.client.clone();
        let task = cx.background_executor().spawn(async move { crate::open_shown::open_shown_file(&client, &shown) });
        self.tasks.retain(|task| !task.is_ready());
        // (A file that's gone, or a computer that doesn't answer, says so on its tile.)
        let (previews, path) = (self.composer.read(cx).previews().clone(), PathBuf::from(path));
        self.tasks.push(cx.spawn(async move |_, cx| {
            let trouble = task.await.err().map(|error| sent_file_trouble(&error));
            previews.update(cx, |previews, cx| previews.set_trouble(path, trouble, cx));
        }));
    }

    /// Retries a failed shown-file fetch (either picture bytes or `file_info`).
    pub fn retry_shown_file(&mut self, id: &str, cx: &mut Context<Self>) {
        if matches!(self.pictures.get(id), Some(Read::Failed { .. })) {
            self.read_picture_again(id, cx);
        }
        if matches!(self.shown_info.get(id), Some(crate::shown_files::InfoRead::Failed(_))) {
            self.shown_info.remove(id);
            self.shown_open.remove(id);
            self.read_shown_files(cx);
            self.shown_file_changed(id);
            cx.notify();
        }
    }

    /// Opens picture `id` in the unified Stage image viewer over the window, with every picture
    /// in this conversation in the gallery.
    pub fn open_picture(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let all = self.all_pictures();
        let Some(active) = all.iter().position(|picture| picture.id == id) else {
            return;
        };
        let here = self.client.here();
        let items: Vec<crate::image_viewer::ViewerItem> = all
            .into_iter()
            .map(|picture| {
                let read = self
                    .pictures
                    .get(picture.id.as_str())
                    .cloned()
                    .unwrap_or(Read::Reading);
                let local_path = match &picture.source {
                    kuvo_box::pictures::Source::Local(path) => Some(path.clone()),
                    kuvo_box::pictures::Source::File(uri) if here => {
                        uri.strip_prefix("file://").map(std::path::PathBuf::from)
                    }
                    _ => None,
                };
                let client = self.client.clone();
                let source = picture.source.clone();
                let wakes = matches!(source, kuvo_box::pictures::Source::File(_)).then(|| self.client.clone());
                let loader: std::sync::Arc<dyn Fn() -> Read + Send + Sync> =
                    std::sync::Arc::new(move || pictures::read(&client, &source));
                crate::image_viewer::ViewerItem {
                    id: picture.id,
                    name: picture.name.unwrap_or_else(|| "Picture".into()),
                    caption: picture.caption,
                    source_tag: "Conversation".into(),
                    local_path,
                    read,
                    wakes,
                    loader: Some(loader),
                }
            })
            .collect();
        self.viewing = Some(id.to_owned());
        let this = cx.entity().downgrade();
        let on_change: crate::image_viewer::OnChange = Rc::new(move |next, _, cx| {
            this.update(cx, |this, cx| {
                this.viewing = next.map(str::to_owned);
                cx.notify();
            })
            .ok();
        });
        let opened = crate::image_viewer::open(
            crate::image_viewer::OpenRequest {
                items,
                active,
                return_focus: Some(self.composer.focus_handle(cx)),
                on_change: Some(on_change),
            },
            window,
            cx,
        );
        if !opened {
            self.viewing = None;
        }
        cx.notify();
    }

    /// The picture opened, if any.
    pub fn viewing(&self) -> Option<&str> {
        self.viewing.as_deref()
    }

    /// A question of one of its sessions that still waits on it stays open, and collapses like the
    /// rest once it's answered (its box no longer says that session asks, or it asked again).
    fn keep_asks_open(&mut self, cx: &mut Context<Self>) {
        let asking = self.bars.read(cx).waiting_questions();
        let waiting = entries::waiting_asks(&self.entries, &asking);
        if waiting == *self.waiting_asks {
            return;
        }
        let was = std::mem::replace(&mut self.waiting_asks, Rc::new(waiting));
        for fold in was.difference(&self.waiting_asks) {
            self.open.remove(fold);
        }
        for fold in self.waiting_asks.difference(&was) {
            self.open.insert(fold.clone());
        }
        for fold in was.symmetric_difference(&self.waiting_asks) {
            if let Some(ix) = self.entries.iter().position(|entry| entry.holds(fold)) {
                self.list.changed(ix);
            }
        }
        cx.notify();
    }

    /// Whether a command under way is printing. Nothing opens for it: its output shows only once
    /// you open it (the user, 12-12: "collapsed by default and that's it"), and stays as you leave it.
    fn note_printing(&mut self) {
        self.printing = self.entries.iter().any(|entry| match entry {
            Entry::Steps { items, .. } => items.iter().any(|(step, n)| matches!(&step.content[*n], Content::Tool { name, state, .. } if entries::live_output(name, state).is_some())),
            _ => false,
        });
    }

    pub(crate) fn open_folds(&self) -> Rc<[Fold]> {
        self.open.difference(&self.waiting_asks).cloned().collect()
    }

    /// Back to a view that was released. Restore before the first frame, including
    /// when the conversation's rows come from its computer later.
    pub(crate) fn restore_folds(&mut self, folds: &[Fold], cx: &mut Context<Self>) {
        self.open.extend(folds.iter().cloned());
        if !self.entries.is_empty() {
            self.follow_outputs(cx);
            self.find_pictures();
            self.read_pictures(cx);
        }
        cx.notify();
    }

    /// Opens or closes a thinking block or a tool step, or folds an output again.
    pub fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        // What was pressed stays where it is: a turn's steps open above its line, anything else
        // under itself (and goes up just as far as that needs to show).
        let line = self.entries.iter().position(|entry| entry.line().is_some() && entry.holds(&fold));
        match (&fold, line) {
            (Fold::Turn(_) | Fold::Earlier(_), Some(line)) => self.list.hold(line),
            (Fold::Step(step, n) | Fold::Thinking(step, n) | Fold::Whole(step, n, _), _) if !self.open.contains(&fold) => self.list.open_under(format!("{step}:{n}")),
            (Fold::Step(..) | Fold::Thinking(..) | Fold::Whole(..), _) => self.list.hold_above(),
            _ => {}
        }
        if !self.open.remove(&fold) {
            self.open.insert(fold.clone());
        } else if let (Fold::Turn(turn), Some((_, did))) = (&fold, line.and_then(|line| self.entries[line].line())) {
            // (Opened again, it's to the latest of them.)
            self.open.retain(|fold| match fold {
                Fold::Earlier(earlier) => earlier != turn,
                Fold::From(step, n) => did.position(step, *n).is_none(),
                _ => true,
            });
        }
        self.follow_outputs(cx);
        self.fold_changed(&fold);
        // (A step opened shows what it brought back for itself.)
        self.find_pictures();
        self.read_pictures(cx);
        cx.notify();
    }

    /// The rows `fold` is in, drawn again: a turn's line, and what of its steps stands in the chat.
    fn fold_changed(&self, fold: &Fold) {
        for (ix, _) in self.entries.iter().enumerate().filter(|(_, entry)| entry.holds(fold)) {
            self.list.changed(ix);
        }
    }

    /// Opens step `n` of `step` (a tool step, to what it printed or changed), and its turn's steps.
    pub fn open_step(&mut self, step: &str, n: usize, cx: &mut Context<Self>) {
        let fold = Fold::Step(step.to_owned(), n);
        let line = self.entries.iter().find_map(|entry| entry.line().and_then(|(turn, did)| Some((turn.to_owned(), did.position(step, n)?, did.first_shown(turn, &self.open)))));
        if let Some((turn, at, first)) = line {
            self.open.insert(Fold::Turn(turn.clone()));
            if at < first {
                self.open.insert(Fold::Earlier(turn.clone()));
            }
            self.fold_changed(&Fold::Turn(turn));
        }
        self.fold_changed(&fold);
        self.open.insert(fold);
        self.follow_outputs(cx);
        self.find_pictures();
        self.read_pictures(cx);
        cx.notify();
    }

    /// Asks for the page that couldn't be read, again.
    fn try_earlier_again(&mut self, cx: &mut Context<Self>) {
        if self.try_stretch_again(cx) {
            return;
        }
        self.earlier_failed = None;
        if let Some(follow) = &self.follow {
            follow.load_earlier();
        }
        self.start_changed();
        cx.notify();
    }

    /// The rows that say how the page before is coming, drawn again: the way back to it, and a
    /// turn's opened steps that begin there.
    fn start_changed(&self) {
        for (ix, entry) in self.entries.iter().enumerate() {
            if matches!(entry, Entry::Earlier | Entry::Later) || entry.line().is_some_and(|(turn, did)| did.wants_start(turn, &self.open)) {
                self.list.changed(ix);
            }
        }
    }

    /// The files of yours whose box's copy came without them, until a copy with its own comes
    /// (never dropped from sight in between), as tiles under it. Its pictures show as pictures,
    /// from here.
    fn files_kept(&self, id: &str, cx: &App) -> Vec<Carried> {
        let composer = self.composer.read(cx);
        let Some(kept) = composer.outgoing().iter().find(|outgoing| outgoing.arrived && outgoing.id == id) else { return Vec::new() };
        kept.files
            .iter()
            .filter(|path| !kuvo_box::pictures::is_picture_path(&path.to_string_lossy()))
            .map(|path| Carried::new(path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(), How::Here(path.to_string_lossy().into_owned())))
            .collect()
    }

    /// Under one of yours its box holds, for the agent's next step (or until there's a model to
    /// answer it: then nothing sends it now): Edit takes it back to the composer, Remove takes it
    /// back for good, as the queue offers them.
    fn waiting_actions(&self, id: &str, view: &Entity<ConversationView>) -> AnyElement {
        let listed = self.queued().iter().find(|item| item.id == id);
        // (The agent has it: nothing takes it back any more.)
        if listed.is_some_and(Item::handed_over) {
            return div().into_any_element();
        }
        let sends = !listed.is_some_and(Item::goes_by_itself);
        let (now, edit, remove) = (view.clone(), view.clone(), view.clone());
        let (now_id, edit_id, remove_id) = (id.to_owned(), id.to_owned(), id.to_owned());
        let (now_selector, edit_selector, remove_selector) = (format!("now-waiting-{id}"), format!("edit-waiting-{id}"), format!("remove-waiting-{id}"));
        div()
            .flex()
            .gap(space::S1)
            .when(sends, |d| d.child(div().debug_selector(move || now_selector).child(Button::new(SharedString::from(format!("now-waiting-{id}")), "Send Now").ghost().size(ButtonSize::Small)
                .tooltip("Send Now: stops the agent's current step and gives it this")
                .on_click(move |_, _, cx| {
                    now.update(cx, |this, cx| this.send_queued_now(now_id.clone(), None, cx));
                }))))
            // (It's written in the composer: not while there's none.)
            .when(self.takes_edits(), |d| d.child(div().debug_selector(move || edit_selector).child(Button::new(SharedString::from(format!("edit-waiting-{id}")), "Edit").ghost().size(ButtonSize::Small).on_click(move |_, window, cx| {
                edit.update(cx, |this, cx| {
                    this.edit_waiting(edit_id.clone(), false, cx);
                    let focus = this.composer.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                });
            }))))
            .child(div().debug_selector(move || remove_selector).child(Button::new(SharedString::from(format!("remove-waiting-{id}")), "Remove").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| {
                remove.update(cx, |this, cx| this.unqueue(remove_id.clone(), false, cx));
            })))
            .into_any_element()
    }

    /// Under one of yours that couldn't go, or is still here waiting for its computer: Edit puts it
    /// back in the composer, Remove takes it back for good. (One waiting goes by itself: nothing
    /// to press for that.)
    fn unsent_actions(&self, id: &str) -> AnyElement {
        let (edit, remove) = (self.composer.clone(), self.composer.clone());
        let (edit_id, remove_id) = (id.to_owned(), id.to_owned());
        let (edit_selector, remove_selector) = (format!("edit-unsent-{id}"), format!("remove-unsent-{id}"));
        div()
            .flex()
            .gap(space::S1)
            .when(self.takes_edits(), |d| d.child(div().debug_selector(move || edit_selector).child(Button::new(SharedString::from(format!("edit-unsent-{id}")), "Edit").ghost().size(ButtonSize::Small).on_click(move |_, window, cx| {
                edit.update(cx, |composer, cx| composer.edit_unsent(&edit_id, cx));
                let focus = edit.focus_handle(cx);
                window.focus(&focus, cx);
            }))))
            .child(div().debug_selector(move || remove_selector).child(Button::new(SharedString::from(format!("remove-unsent-{id}")), "Remove").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| {
                remove.update(cx, |composer, cx| composer.remove_unsent(&remove_id, cx));
            })))
            .into_any_element()
    }

    /// The top row, while there are earlier messages: they're read as it comes into view.
    fn earlier_row(&self, cx_view: &Entity<ConversationView>, _cx: &App) -> AnyElement {
        if let Some(error) = &self.earlier_failed {
            let view = cx_view.clone();
            return kuvo_ui::CouldntLoad::new("earlier-failed", "Earlier messages couldn’t be read.")
                .then(error.clone())
                .on_retry(move |_, _, cx| view.update(cx, |this, cx| this.try_earlier_again(cx)))
                .into_any_element();
        }
        // Asked once for each way back, as the row first shows.
        self.ask_earlier();
        kuvo_ui::LoadingLabel::new("earlier", "Loading earlier messages…").compact().into_any_element()
    }
}

/// A turn's line with its steps open, before its conversation changes: its row and where that is in
/// the view, the first of its steps, the first of them that shows, and how many it has.
struct OpenLine {
    key: String,
    first: Option<(String, usize)>,
    shown: Option<(String, usize)>,
    count: usize,
    place: std::ops::Range<gpui::Pixels>,
}

impl ConversationView {
    /// Why what waits waits, as its box says it (its engine being updated), for tests.
    pub fn queue_line(&self) -> Option<String> {
        self.queue.line.clone()
    }

    /// What waits its turn, over the composer, in the order it goes: each message as you wrote it
    /// (who it's from, when it isn't yours), with what can be done with it as 0.7 offered it: Steer
    /// (into the run under way) or Send, Send Now for one already for the agent's next step, and
    /// Edit (yours) and Remove under the pointer; Resume while a Stop holds it.
    /// What the queue over the composer draws, in order: its box's rows, then yours on their way
    /// to it, drawn at once where its box's rows will be.
    pub fn queue_shown(&self, cx: &App) -> Vec<Item> {
        let mut items: Vec<Item> = self.queue_items().into_iter().cloned().collect();
        items.extend(self.pending_queued(cx));
        items
    }

    /// The messages that wait, with what's said over them: rows of the block on the message box.
    fn queue_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mut items = self.queue_shown(cx);
        let sending: HashSet<String> = self.pending_queued(cx).into_iter().map(|item| item.id).collect();
        let c = cx.theme().colors.clone();
        let running = self.running;
        // What's said over the queue now, as its box says it for whether the conversation runs.
        let bar = self.queue.bar.now(running).clone();
        // Held at a usage limit (#5631): what's said over what waits is its own view, with Send
        // All Now; the box's words for older clients (`line`) aren't said again.
        let limited = self.queue.limit_said().is_some();
        // (Held for a sign-in, the bar at the message box says it, with Resume where it's offered.)
        let in_bar = self.queue.needs.is_some() && !limited;
        // (With nothing waiting, nothing's said over it: a usage limit's row says it. Its box says
        // where something waits that isn't listed.)
        if items.is_empty() && (in_bar || if limited { bar.line.is_none() } else { self.queue.line.is_none() }) {
            return None;
        }
        let bar = if limited || in_bar { kuvo_box::queue::Offered::default() } else { bar };
        let header = limited.then(|| self.limit_header.clone());
        let mut line = self.queue.line.clone().filter(|_| !limited && !in_bar);
        let can_drag = self.queue_move_pending.is_none() && items.iter().filter(|item| item.can_reorder()).take(2).count() == 2;
        let mut previous_slots = HashMap::new();
        let change = self.queue_drag.as_ref().or(self.queue_move_pending.as_ref());
        if let Some(change) = change {
            let mut movable: Vec<_> = items.iter().filter(|item| item.can_reorder()).cloned().collect();
            if let (Some(from), Some(to)) = (
                movable.iter().position(|item| item.id == change.item),
                movable.iter().position(|item| item.id == change.anchor),
            ) {
                if self.queue_drag.is_some() {
                    previous_slots.extend(items.iter().enumerate().map(|(index, item)| (item.id.clone(), index)));
                }
                let item = movable.remove(from);
                let to = to - usize::from(from < to) + usize::from(!change.before);
                movable.insert(to, item);
                for (row, moved) in items.iter_mut().filter(|item| item.can_reorder()).zip(movable) {
                    *row = moved;
                }
            }
        }
        let editing = self.composer.read(cx).editing_id().map(str::to_owned);
        let rows = items.iter().enumerate().map(|(index, item)| {
            let editing_here = editing.as_deref() == Some(item.id.as_str());
            // Yours on its way to the queue: drawn as its row will be, with what's done with one
            // once its box lists it.
            let pending = sending.contains(&item.id);
            let (remove_id, go_id) = (item.id.clone(), item.id.clone());
            let selector = format!("queued-{}", item.id);
            // Where it stands: for after the run, or for the agent's next step.
            let steered = !item.is_queued() && !item.is_on_box();
            let mark = Icon::new(if steered { IconName::ArrowRight } else { IconName::QueuedMessage }).size(IconSize::Nav).color(c.text_faint);
            let lead: AnyElement = match &item.from {
                Some(from) => div().flex().flex_none().items_center().gap(space::S1_5).child(mark).child(div().max_w(px(100.)).truncate().text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(from.clone())).into_any_element(),
                None => mark.into_any_element(),
            };
            // What's offered on it now, as its box says for whether the conversation runs: its
            // way on, a line, and the rest in its menu.
            let offered = item.actions.as_ref().map(|actions| actions.now(running).clone()).unwrap_or_default();
            // (None where the box offers no main action.)
            let go_steers = offered.go.as_ref().is_some_and(|go| go.id == "steer");
            let go_label = SharedString::from(offered.go.as_ref().map(|go| go.title.clone()).unwrap_or_default());
            let go = offered.go.clone().map(|go_action| {
                let go_selector = format!("go-{}", item.id);
                div().flex_none().debug_selector(move || go_selector).child(
                    Button::new(SharedString::from(format!("go-{}", item.id)), go_label.clone())
                        .ghost()
                        .quiet()
                        .when(go_steers, |button| button.icon(IconName::Steer).icon_size(IconSize::Nav))
                        .size(ButtonSize::Small)
                        .when_some(go_action.tooltip, |button, tooltip| button.tooltip(tooltip))
                        .on_click(cx.listener(move |this, _, _, cx| if go_steers { this.steer_queued(go_id.clone(), cx) } else { this.send_queued_now(go_id.clone(), go_action.stop.clone(), cx) })),
                )
            });
            let reason = offered.line.as_ref().filter(|_| !editing_here);
            let previous = index.checked_sub(1).map(|i| &items[i]).filter(|above| editing.as_ref() != Some(&above.id));
            let above = previous.and_then(|item| item.actions.as_ref()).and_then(|actions| actions.now(running).line.as_ref());
            let next_step = reason.filter(|line| Some(*line) != above).map(|line| {
                let selector = format!("next-step-{}", item.id);
                div().debug_selector(move || selector).truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(line.clone()).into_any_element()
            });
            let files = match item.files.as_slice() {
                [] => None,
                [one] => Some(one.clone()),
                many => Some(format!("{} files", many.len())),
            };
            let name = files.clone().map(|text| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(text).into_any_element());
            // A right-click offers what its box offers (as 0.7's did: Steer while it runs, Send
            // Now, Edit on yours, and Remove, apart).
            let view = cx.entity();
            let (menu_item, entries) = (item.id.clone(), offered.menu.clone());
            let menu = move |_: &mut Window, cx: &mut App| {
                let (view, item, entries) = (view.clone(), menu_item.clone(), entries.clone());
                cx.new(|cx| {
                    let mut menu = Menu::new(cx);
                    for action in entries {
                        let (view, item) = (view.clone(), item.clone());
                        menu = match action.id.as_str() {
                            "steer" => menu.entry(MenuEntry::new(action.title).on_select(move |_, cx| view.update(cx, |this, cx| this.steer_queued(item.clone(), cx)))),
                            "now" => menu.entry(MenuEntry::new(action.title).on_select(move |_, cx| view.update(cx, |this, cx| this.send_queued_now(item.clone(), action.stop.clone(), cx)))),
                            "edit" => menu.entry(MenuEntry::new(action.title).on_select(move |window, cx| {
                                view.update(cx, |this, cx| {
                                    this.edit_waiting(item.clone(), true, cx);
                                    let focus = this.composer.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                })
                            })),
                            "remove" => menu.separator().entry(MenuEntry::new(action.title).destructive().on_select(move |_, cx| view.update(cx, |this, cx| this.unqueue(item.clone(), false, cx)))),
                            // (One a newer box offers that this client doesn't know: not drawn.)
                            _ => menu,
                        };
                    }
                    menu
                })
            };
            let more = format!("queue-more-{}", item.id);
            let draggable = can_drag && item.can_reorder() && !pending;
            let dragging_here = self.queue_dragging.as_deref() == Some(item.id.as_str());
            let row_id: SharedString = format!("queued-{}", item.id).into();
            let keyboard = item.id.clone();
            let drag = QueueDrag {
                owner: cx.entity().entity_id(), item: item.id.clone(),
                words: item.words.lines().next().unwrap_or("").to_owned(), action: go_label, steers: go_steers,
            };
            let owner = cx.entity().downgrade();
            let row = kuvo_ui::on_box::row()
                .id(row_id.clone())
                .debug_selector(move || selector)
                .h(QUEUE_ROW_HEIGHT)
                .hover(|s| s.bg(c.hover))
                .when_some(reason.cloned(), |row, line| row.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(line.clone()).build(cx)))
                .when(item.can_reorder(), |d| d.tab_index(0).focus_visible(|d| kuvo_ui::button::line_focus(d, c.accent, c.hover)))
                .when(draggable, |d| d
                    .cursor_grab()
                    .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                        let key = event.keystroke.key.as_str();
                        if event.keystroke.modifiers.alt && matches!(key, "up" | "down") {
                            this.keyboard_queue_move(&keyboard, key == "up", cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_drag(drag, move |drag, offset, _, cx| {
                        let row = owner.update(cx, |this, cx| {
                            this.queue_dragging = Some(drag.item.clone());
                            this.queue_drag = None;
                            cx.notify();
                            this.queue_scroll.bounds()
                        }).unwrap_or_default();
                        cx.new(|_| QueueDragPreview { drag: drag.clone(), row, pointer_offset_x: offset.x })
                    }))
                .when(dragging_here, |d| d.opacity(0.))
                .child(lead)
                .child(div().flex().flex_1().min_w_0().items_center()
                    .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(item.words.lines().next().unwrap_or("").to_owned()))
                    .children(files.map(|files| div().id(SharedString::from(format!("queued-files-{}", item.id))).flex_none().ml(space::S2)
                        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(files.clone()).build(cx))
                        .child(Icon::new(IconName::Paperclip).size(IconSize::Nav).color(c.text_faint))))
                    .child(queue_details(name, next_step)))
                // In the composer to change in place: it says so, and nothing else is done with it meanwhile.
                .children(editing_here.then(|| {
                    let selector = format!("editing-{}", item.id);
                    div().debug_selector(move || selector).flex_none().pr(space::S2).text_ui(TypeSize::Caption).text_color(c.text_faint).child("Editing…")
                }))
                .when(!editing_here, |row| row
                // (Yours on its way too: what's done with one acts by its id, and its box settles it.)
                .children(go)
                .child({
                    let selector = format!("remove-{}", item.id);
                    div().flex_none().debug_selector(move || selector).child(
                        Button::icon_only(SharedString::from(format!("remove-{}", item.id)), IconName::Trash, "Remove")
                            .ghost().quiet().size(ButtonSize::Small).icon_size(IconSize::Nav)
                            .on_click(cx.listener(move |this, _, _, cx| this.unqueue(remove_id.clone(), false, cx))),
                    )
                })
                .child(div().flex_none().debug_selector({
                    let selector = more.clone();
                    move || selector
                }).child(
                    PopoverMenu::button(SharedString::from(more.clone()), Button::icon_only(SharedString::from(format!("open-{more}")), IconName::More, "More actions")
                            .ghost().quiet().size(ButtonSize::Small).icon_size(IconSize::Nav), menu.clone())
                        .above().align_right(),
                )));
            let row = match previous_slots.get(&item.id) {
                Some(previous) if !dragging_here && *previous != index => {
                    let distance = QUEUE_ROW_HEIGHT * (*previous as f32 - index as f32);
                    row.with_animation((row_id, self.queue_drag_motion as usize),
                        Animation::new(std::time::Duration::from_millis(130)).with_easing(gpui::ease_out_quint()),
                        move |row, progress| row.relative().top(distance * (1. - progress)))
                        .into_any_element()
                }
                _ => row.into_any_element(),
            };
            ContextMenuArea::new(SharedString::from(format!("queued-menu-{}", item.id)), row, menu).into_any_element()
        });
        Some(
            div()
                .debug_selector(|| "queue".into())
                .w_full()
                .flex()
                .flex_col()
                .children(header)
                .children((bar.line.is_some() || bar.go.is_some()).then(|| {
                    // (Why it waits stands beside what's offered on it.)
                    let line = bar.line.clone().or_else(|| line.take());
                    div().flex().items_center().justify_between().gap(space::S2).px(space::S2)
                        .text_ui(TypeSize::Caption).text_color(c.text_muted)
                        .child(div().min_w_0().debug_selector(|| "queue-says".into()).children(line))
                        .children(bar.go.clone().filter(|go| go.id == "resume").map(|go| div().debug_selector(|| "queue-resume".into()).child(
                            Button::new("queue-resume", go.title).ghost().size(ButtonSize::Small).when_some(go.tooltip, |button, tooltip| button.tooltip(tooltip)).on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))),
                        )))
                }))
                .children(line.map(|line| div().debug_selector(|| "queue-line".into()).px(space::S2).pb(space::S1).text_ui(TypeSize::Caption).text_color(c.text_muted).child(line)))
                .child(div().id("queue-rows").max_h(QUEUE_ROW_HEIGHT * 4.).overflow_y_scroll().track_scroll(&self.queue_scroll)
                    .on_drag_move(cx.listener(Self::drag_over_queue))
                    .on_drop(cx.listener(|this, drag: &QueueDrag, window, cx| {
                        if drag.owner != cx.entity().entity_id() { return; }
                        if let Some(change) = this.queue_move_at(drag, window.mouse_position()) {
                            this.commit_queue_move(change, cx);
                        }
                        this.cancel_queue_drag(cx);
                    }))
                    .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                        if this.queue_dragging.is_some() { this.cancel_queue_drag(cx); }
                    }))
                    .children(rows))
                .into_any_element(),
        )
    }
}

/// `session`'s conversation as its box has it now, read at once (no follow): for shots and tests,
/// handed to [`ConversationView::take`] as a follow would hand it.
#[cfg(feature = "stand-in")]
pub fn read_now(client: &BoxClient, session: &str) -> kuvo_box::Result<kuvo_box::Conversation> {
    let mut conversation = kuvo_box::follow::read_at_once(client, session)?;
    conversation.working_title = Some("Working…".into());
    Ok(conversation)
}

impl ConversationView {
    /// Where its line is drawn: over it, so that it isn't laid out again as the line moves.
    pub(crate) fn line_stage(&self) -> &kuvo_ui::LineStage {
        &self.stage
    }

    /// How many times it was laid out.
    #[cfg(feature = "stand-in")]
    pub fn drawn(&self) -> usize {
        self.stage.chats()
    }

    /// What the line's face and its last message's do now: once, and what they have their eyes on.
    #[cfg(feature = "stand-in")]
    pub fn faces_do(&self, cx: &App) -> [(Option<kuvo_ui::bot::Moment>, Option<kuvo_ui::bot::Attention>); 2] {
        [self.stage.doing(cx), self.stage.faces().doing(MessageFace::LAST, cx)]
    }

    /// How its rows stand, where it's a bot's own chat.
    fn bot_rows(&self, sign_ins: Option<&entries::SignIns>, cx: &App) -> Option<Vec<BotRow>> {
        self.bot.as_ref()?;
        let open_again = self.asks.read(cx).open_proposals();
        let signs_in = |step: &kuvo_box::messages::Step, n: usize| match &step.content[n] {
            content @ Content::Tool { integration: Some(id), .. } if entries::step_failed(content) => sign_ins.is_some_and(|line| line(id, &format!("{}:{n}", step.id), cx).is_some()),
            _ => false,
        };
        Some(entries::bot_rows(&self.entries, |ix| match &self.entries[ix] {
            Entry::Proposed { record, .. } => !open_again.contains(&record.id),
            entry @ Entry::Steps { items, .. } => {
                self.row_shown_files.get(entry.key()).is_some_and(|(_, files)| !files.is_empty())
                    || self.row_pictures.get(entry.key()).is_some_and(|(_, _, pictures)| !pictures.is_empty())
                    || items.iter().any(|(step, n)| signs_in(step, *n))
            }
            _ => true,
        }, |id| self.queued().iter().any(|item| item.id == id && item.shown_in.as_deref() == Some("conversation"))))
    }

    /// A bot's chat with nothing in it yet: who it is and what it's for, so what to write to it.
    fn bots_page(&self, cx: &App) -> Option<AnyElement> {
        let Whose { name, job, .. } = self.bot.as_ref().filter(|bot| !bot.name.is_empty())?;
        Some(kuvo_ui::Empty::new("conversation-empty", name.clone()).face(MessageFace::new(self.worker(cx)).large().on(Some((self.stage.faces().clone(), self.list.bottom_inset())))).then(job.clone()).quiet().into_any_element())
    }

    /// A picture arriving can move a message's footer even when its words stayed the same.
    fn rows_stand(&mut self, rows: &[(bool, entries::Next)]) {
        self.working_room.stands(rows.iter().map(|(_, next)| *next));
        let now = || self.entries.iter().zip(rows).map(|(entry, (footer, next))| (entry.key(), *footer, *next));
        if self.stood.iter().map(|(key, footer, next)| (key.as_str(), *footer, *next)).eq(now()) { return; }
        let was: HashMap<&str, _> = self.stood.iter().map(|(key, footer, next)| (key.as_str(), (*footer, *next))).collect();
        for (ix, _) in now().enumerate().filter(|(_, (key, footer, next))| was.get(key).is_some_and(|was| *was != (*footer, *next))) {
            self.list.list_state().remeasure_items(ix..ix + 1);
        }
        self.stood = now().map(|(key, footer, next)| (key.to_owned(), footer, next)).collect();
    }

    /// The selectable text of `entry`, as it's drawn. (A bot's line while it works opens nothing.)
    fn units_of(&self, entry: &Entry, open: &HashSet<Fold>, items: Option<&crate::queue::chat_references::Items>) -> Vec<selection::Unit> {
        if self.bot.is_some() && matches!(entry, Entry::Working(_)) { return Vec::new(); }
        entries::units(entry, open, items)
    }
}

impl Render for ConversationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stage.clear();
        if let Some(pending) = self.catch_up.as_ref().filter(|pending| pending.ready()) {
            let after = pending.after;
            let view = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.catch_up.as_ref().is_some_and(|pending| pending.after == after) {
                        this.finish_catch_up(true, cx);
                    }
                });
            });
            window.request_animation_frame();
        }
        self.chat_references.refresh(self.entries.iter().rev().flat_map(Entry::reference_text), &self.session, &self.client, self.live, self.list.clone(), cx);
        self.wire_asks(cx);
        self.beside.keep(std::slice::from_ref(&self.asks), &self.composer, window, cx);
        self.give_back_keys(window, cx);
        self.keyboard_follows(window, cx);
        // (↓ was pressed over a stretch.)
        if self.back.is_some() && !self.list.is_apart() {
            self.show_newest(cx);
        }
        if let Some(flight) = &self.flight {
            if flight.p(cx) < 1. {
                window.request_animation_frame();
            } else {
                self.flight = None;
            }
        }
        let find = self.find_bar(cx);
        let view = cx.entity();
        // A suggestion can grow into one line of space below the list. The gap inside
        // the last row belongs to Copy and Quote, even when they're hidden.
        let suggestion_room = TypeSize::Body.line_height();
        let body: AnyElement = if !self.read || self.cached && self.entries.is_empty() && self.away.is_none() {
            match &self.problem {
                Some(Problem::Gone(why)) => kuvo_ui::Empty::new("conversation-gone", why.clone()).quiet().into_any_element(),
                // (Not read yet, as its computer or this one restarts: it's read again, and why it
                // couldn't be is said over the composer, never in the page's place.)
                Some(Problem::Failed(..)) | None => kuvo_ui::LoadingLabel::new("loading", "Loading the conversation…").fill().into_any_element(),
            }
        } else if self.entries.is_empty() && self.wake.is_none() && let Some(away) = self.away.as_ref().filter(|away| away.standby) {
            // (It sleeps, and nothing of it is kept here: opened again by the window, it waits to be
            // asked for.)
            let opener = view.downgrade();
            kuvo_ui::CouldntLoad::new("conversation-asleep", format!("{} Is on Standby", away.computer.name))
                .quiet()
                .then("Its messages show here once it’s awake.")
                .on_retry(move |_, _, cx| {
                    opener.update(cx, |this, cx| this.opened_by_user(cx)).ok();
                })
                .retry_label("Open")
                .into_any_element()
        } else if self.entries.is_empty() && let Some(away) = &self.away {
            // (Its computer away, and no copy of it kept here yet.)
            kuvo_ui::CouldntLoad::new("conversation-away", format!("Waiting for {}", away.computer.name)).then("Its messages show here once it answers.").quiet().into_any_element()
        } else if self.entries.is_empty() && let Some(page) = self.bots_page(cx) {
            page
        } else if self.entries.is_empty() {
            kuvo_ui::Empty::new("conversation-empty", "Nothing Here Yet").then("Write below to start.").quiet().into_any_element()
        } else {
            let list_view = view.clone();
            let opener = view.clone();
            let open: std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)> = std::rc::Rc::new(move |id: &str, window: &mut Window, cx: &mut App| {
                opener.update(cx, |this, cx| this.open_picture(id, window, cx));
            });
            let reader = view.clone();
            let again: std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)> = std::rc::Rc::new(move |key: &str, _: &mut Window, cx: &mut App| {
                reader.update(cx, |this, cx| this.read_picture_again(key, cx));
            });
            let file_opener = view.clone();
            let reached = self.list.clone();
            let reach: kuvo_ui::chat_list::OnReach = Rc::new(move |bounds, _| reached.show(bounds));
            let open_file: std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)> = std::rc::Rc::new(move |id: &str, _: &mut Window, cx: &mut App| {
                file_opener.update(cx, |this, cx| this.open_shown_file(id, cx));
            });
            let path_opener = view.clone();
            let open_path: std::rc::Rc<dyn Fn(&str, Option<&str>, &mut Window, &mut App)> = std::rc::Rc::new(move |path: &str, uri: Option<&str>, _: &mut Window, cx: &mut App| {
                path_opener.update(cx, |this, cx| this.open_sent_file(path, uri, cx));
            });
            let file_retrier = view.clone();
            let retry_file: std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)> = std::rc::Rc::new(move |id: &str, _: &mut Window, cx: &mut App| {
                file_retrier.update(cx, |this, cx| this.retry_shown_file(id, cx));
            });
            // One time, Copy and Quote for each reply, at its end, shown while the pointer is on
            // any of its rows (the user, 11-22: "for each full response").
            let sign_ins = self.sign_ins(window, cx);
            let bot_rows = self.bot_rows(sign_ins.as_ref(), cx);
            let nexts: Vec<entries::Next> = match &bot_rows {
                Some(rows) => rows.iter().map(|row| row.next).collect(),
                None => entries::session_rows(&self.entries),
            };
            let last_face = bot_rows.as_ref().and_then(|rows| rows.iter().rposition(|row| row.inset && row.first));
            let stand: Vec<_> = nexts.iter().enumerate().map(|(ix, next)| (bot_rows.as_ref().is_some_and(|rows| rows[ix].footer.is_some()), *next)).collect();
            self.rows_stand(&stand);
            let ends = match &bot_rows {
                Some(rows) => rows.iter().map(|row| row.end).collect(),
                None => entries::reply_ends(&self.entries),
            };
            // A trailing step count or status line still belongs to the answer above it.
            let last_answer = (0..ends.len()).rev().find(|&ix| {
                ends[ix].is_some() || matches!(self.entries[ix], Entry::Message(_) | Entry::Working(_) | Entry::Outgoing { .. } | Entry::Group { .. })
            }).and_then(|ix| ends[ix]);
            let hovered_end = self.hovered_row.as_ref().and_then(|row| self.entries.iter().position(|entry| entry.key() == row)).and_then(|ix| ends[ix]);
            let items = self.chat_references.items();
            let first = self.first_jobs.clone().filter(|_| self.greeting().is_some());
            self.list.fill_first(first.is_some());
            let (rows, reach_job) = (self.list.clone(), reach.clone());
            let list = chat_list(&self.list, move |ix, window, cx| {
                if ix == 0 && let Some(jobs) = &first {
                    return crate::first_jobs::row(jobs, rows.first_room(), reach_job.clone(), window, cx).into_any_element();
                }
                let cx: &App = cx;
                let this = list_view.read(cx);
                let Some(entry) = this.entries.get(ix) else { return div().into_any_element() };
                let own = match entry {
                    Entry::TurnEnd { id, line, detail, actions, .. } if !actions.is_empty() => {
                        let went_back = this.went_back.as_ref().filter(|(end, _)| end == id).map(|(_, went)| went);
                        let detail = match went_back {
                            Some(Ok(())) => Some("Going back to the normal version. You can keep working.".to_owned()),
                            Some(Err(why)) => Some(why.clone()),
                            None => detail.clone(),
                        };
                        let mut notice = kuvo_ui::Notice::inline(SharedString::from(format!("stop-{id}")), Tone::Error, line.clone()).detail_opt(detail);
                        if !matches!(went_back, Some(Ok(()))) && this.problem.is_none() && this.away.is_none() {
                            let buttons = actions.iter().enumerate().filter_map(|(index, action)| {
                                let label = match action {
                                    // (The bar at the message box asks for it, where it's what's missing.)
                                    StopAction::SignInAgain { .. } if ix + 1 < this.entries.len() || this.composer.read(cx).needed().is_some() => return None,
                                    StopAction::OpenAccounts { label } | StopAction::SignInAgain { label, .. } | StopAction::UseModel { label, .. } | StopAction::GoBack { label, .. } => label,
                                };
                                let (view, action, end) = (list_view.downgrade(), action.clone(), id.clone());
                                let key = format!("continue-{id}-{index}");
                                let button = Button::new(SharedString::from(key.clone()), label.clone())
                                    .size(ButtonSize::Small).on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| this.continue_on(&end, &action, cx)).ok();
                                    });
                                Some(div().debug_selector(move || key.into()).child(button))
                            }).collect::<Vec<_>>();
                            if !buttons.is_empty() {
                                notice = notice.below(div().flex().flex_wrap().gap(space::S2).children(buttons));
                            }
                        }
                        notice.into_any_element()
                    }
                    Entry::Earlier => this.earlier_row(&list_view, cx),
                    Entry::Later => this.later_row(&list_view),
                    // (Its box has it, or it's still here.)
                    Entry::Outgoing { id, failed: None, held: true, .. } if this.queued().iter().any(|item| item.id == *id) => this.waiting_actions(id, &list_view),
                    Entry::Outgoing { id, failed: Some(_), .. } | Entry::Outgoing { id, held: true, .. } => this.unsent_actions(id),
                    Entry::Outgoing { id, waits: true, .. } => this.waiting_actions(id, &list_view),
                    _ => div().into_any_element(),
                };
                let kept = match entry {
                    Entry::Message(message) => this.files_kept(message.id(), cx),
                    _ => Vec::new(),
                };
                let toggle_view = list_view.clone();
                let toggle = move |fold: Fold, cx: &mut App| toggle_view.update(cx, |this, cx| this.toggle(fold, cx));
                let (bars, group_bars, chats, chat_bars) = (this.bars.clone(), this.bars.clone(), this.bars.clone(), this.bars.clone());
                let bot = bot_rows.as_ref().and_then(|rows| rows.get(ix).copied());
                let around = entries::Around {
                    bot,
                    next: nexts.get(ix).copied().unwrap_or_default(),
                    stage: Some((this.stage.clone(), this.list.bottom_inset())),
                    last: bot.is_some() && last_face == Some(ix),
                    sign_ins: sign_ins.clone(),
                    open_session: Rc::new(move |session: &str, window: &mut Window, cx: &mut App| bars.update(cx, |bars, cx| bars.open(session, None, window, cx))),
                    open_group: Rc::new(move |group: &str, window: &mut Window, cx: &mut App| group_bars.update(cx, |bars, cx| bars.open_group(group, window, cx))),
                    group_chat: Rc::new(move |chat, cx| chats.read(cx).group_chat(chat, cx)),
                    open_group_chat: Rc::new(move |chat, window, cx| chat_bars.update(cx, |bars, cx| bars.open_group_chat(chat, window, cx))),
                    parties: true,
                    worker: this.worker(cx),
                    instead: this.working_instead(cx),
                    // (A bot's line says so, and its card what it is.)
                    waiting: bot.is_none() && this.asks.read(cx).waits_for_answer() && (matches!(entry, Entry::Working(_)) || this.entries.iter().rposition(|entry| matches!(entry, Entry::Steps { .. })) == Some(ix)),
                    asks: this.waiting_asks.clone(),
                    records: Some(crate::proposal::Records {
                        open: Rc::new(this.asks.read(cx).open_proposals()),
                        opening: this.reopening.clone(),
                        failed: this.reopen_failed.clone(),
                        again: Rc::new({
                            let view = list_view.downgrade();
                            move |id: &str, cx: &mut App| { view.update(cx, |this, cx| this.propose_again(id, cx)).ok(); }
                        }),
                        undos: this.undos.clone(),
                        undo: Rc::new({
                            let view = list_view.downgrade();
                            move |id: &str, restore, cx: &mut App| { view.update(cx, |this, cx| this.take_back(id, restore, cx)).ok(); }
                        }),
                        see: Rc::new({
                            let view = list_view.downgrade();
                            move |id: &str, cx: &mut App| { view.update(cx, |this, cx| this.see_offer(id, cx)).ok(); }
                        }),
                        show: Rc::new({
                            let view = list_view.downgrade();
                            move |what: &str, _: &mut Window, cx: &mut App| {
                                let Some(made) = crate::proposal::opens(what) else { return };
                                view.update(cx, |_, cx| cx.emit(OpenMade(made))).ok();
                            }
                        }),
                        job: Rc::new({
                            let view = list_view.downgrade();
                            move |id: &str, cx: &mut App| {
                                view.update(cx, |this, cx| this.open_job(id, cx)).ok();
                            }
                        }),
                        change: Rc::new({
                            let view = list_view.downgrade();
                            move |id: &str, window: &mut Window, cx: &mut App| { view.update(cx, |this, cx| this.change_answer(id, window, cx)).ok(); }
                        }),
                        bots: this.made_bots.clone(),
                        reveal: Rc::new({
                            let view = list_view.downgrade();
                            move |id: &str, cx: &mut App| { view.update(cx, |this, cx| this.reveal_message(id, cx)).ok(); }
                        }),
                    }),
                    start: match (&this.away, &this.earlier_failed) {
                        (Some(away), _) => {
                            let name = &away.computer.name;
                            entries::Start::Away(if away.standby {
                                format!("{name} is on standby. Earlier steps show once it’s awake.")
                            } else if away.updating {
                                format!("{name} is updating. Earlier steps show once it’s back.")
                            } else {
                                format!("{name} is offline. Earlier steps show once it’s back.")
                            }.into())
                        }
                        (None, Some(why)) => {
                            let view = list_view.downgrade();
                            entries::Start::Failed(why.clone().into(), Rc::new(move |cx: &mut App| { view.update(cx, |this, cx| this.try_earlier_again(cx)).ok(); }))
                        }
                        (None, None) => entries::Start::Loading,
                    },
                    now: this.now(),
                };
                // (Asked once for each way back, as the steps before it are looked at.)
                if entry.line().is_some_and(|(turn, did)| did.wants_start(turn, &this.open)) {
                    this.ask_earlier();
                }
                let shown = this.row_pictures.get(entry.key()).map(|(_, _, pictures)| pictures.as_slice()).unwrap_or(&[]);
                let files: Vec<crate::shown_files::ViewModel> = this
                    .row_shown_files
                    .get(entry.key())
                    .map(|(_, row_files)| {
                        row_files
                            .iter()
                            .map(|file| {
                                crate::shown_files::adapt(
                                    file,
                                    this.shown_info.get(&file.id),
                                    this.pictures.get(&file.id),
                                    this.shown_open.get(&file.id),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let file_actions = crate::shown_files::Actions {
                    open_picture: open.clone(),
                    open_file: open_file.clone(),
                    open_path: open_path.clone(),
                    preview_file: this.preview_file.clone(),
                    retry: retry_file.clone(),
                    show_changes: this.show_changes.clone(),
                };
                let looks = Looks { read: &this.pictures, reads: true, shown, open: open.clone(), again: again.clone(), files: &files, file_actions, items: items.clone(), previews: Some(this.composer.read(cx).previews().read(cx)), kept: &kept, reach: Some(reach.clone()), list: Some(this.list.clone()) };
                let reply = ends.get(ix).copied().flatten();
                let ends_reply = reply == Some(ix);
                // Yours being edited: the card in its place, with nothing under it.
                if this.editing_sent() == Some(entry.key()) && let Some(card) = this.edit_sent_card(&list_view, cx) {
                    return entries::frame(ix, entry.key(), card, false);
                }
                // Edit, on one of yours its box says can be sent again in its place.
                let editable = matches!(entry, Entry::Message(message) if matches!(&**message, Message::User(user) if user.can_edit));
                // (One of yours with only files has its row too: its time and Edit.)
                let said = if let Some(footer) = bot.and_then(|row| row.footer) {
                    Some((footer.time, footer.words))
                } else if matches!(entry, Entry::Message(_)) || ends_reply {
                    entries::copyable(entry).map(|(_, time)| (time, Some(ix)))
                        .or_else(|| entries::files_only(entry).map(|time| (time, None)))
                } else {
                    None
                };
                let actions = said.map(|(time, words)| {
                    let key = this.entries[words.unwrap_or(ix)].key().to_owned();
                    let (copier, quoter, editor) = (list_view.clone(), list_view.clone(), list_view.clone());
                    let (copy_key, quote_key, edit_key) = (key.clone(), key.clone(), key.clone());
                    entries::Actions {
                        time: crate::time::said_at(time, this.now()),
                        shown: ends_reply && (hovered_end == Some(ix) || last_answer == Some(ix)),
                        copied: this.copied.as_ref().is_some_and(|(copied, _)| *copied == key),
                        copy: words.is_some().then(|| Rc::new(move |_: &mut Window, cx: &mut App| copier.update(cx, |this, cx| this.copy_message(&copy_key, cx))) as Rc<dyn Fn(&mut Window, &mut App)>),
                        quote: words.is_some().then(|| Rc::new(move |window: &mut Window, cx: &mut App| quoter.update(cx, |this, cx| this.quote_message(&quote_key, window, cx))) as Rc<dyn Fn(&mut Window, &mut App)>),
                        edit: editable.then(|| Rc::new(move |window: &mut Window, cx: &mut App| editor.update(cx, |this, cx| this.edit_sent(&edit_key, window, cx))) as Rc<dyn Fn(&mut Window, &mut App)>),
                    }
                });
                let row = entries::render(ix, entry, &this.open, toggle, own, &around, &this.selection, &looks, actions, cx);
                let row = match this.flight.as_ref().filter(|flight| flight.id == entry.key()) {
                    Some(flight) => flight.drawn(row, cx),
                    None => row,
                };
                match reply {
                    Some(_) => {
                        let (hover_view, key) = (list_view.clone(), entry.key().to_owned());
                        div()
                            .id(SharedString::from(format!("reply-row-{key}")))
                            .on_hover(move |hovered, _, cx| {
                                let hovered = *hovered;
                                hover_view.update(cx, |this, cx| {
                                    if hovered {
                                        if this.hovered_row.as_deref() != Some(key.as_str()) {
                                            this.hovered_row = Some(key.clone());
                                            cx.notify();
                                        }
                                    } else if this.hovered_row.as_deref() == Some(key.as_str()) {
                                        this.hovered_row = None;
                                        cx.notify();
                                    }
                                });
                            })
                            .child(row)
                            .into_any_element()
                    }
                    None => row,
                }
            });
            let left = self.working_room.left(window, cx);
            // Leave the buttons clear of the composer even after a suggestion wraps. (The line has none.)
            let under = match self.entries.last() {
                Some(Entry::Working(_) | Entry::Count(_)) => entries::WorkingRoom::UNDER,
                _ => entries::WorkingRoom::BUTTONS,
            };
            let list = list.track_text(&self.selection).bottom_space(left + under);
            // One selection over all its messages: drag, double and triple click, shift-click, ⌘A
            // and ⌘C, and a right-click's Copy.
            let list = if find.is_some() { list.top_space(find::inset()) } else { list };
            let scroller = self.list.clone();
            let transcript = self.transcript.clone();
            crate::composer::dock::transcript("transcript-menu", &self.selection, &transcript, list, move |by| scroller.scroll_by(by), cx)
        };
        // A problem while it's shown: said above the composer; it's tried again meanwhile.
        let banner = match (&self.problem, self.read) {
            (Some(Problem::Failed(why, _)), _) => Some((why.clone(), Tone::Warning)),
            (Some(Problem::Gone(why)), true) => Some((why.clone(), Tone::Error)),
            _ => None,
        };
        let gone = matches!(self.problem, Some(Problem::Gone(_)));
        // (Words in the list's place sit centred above the composer.)
        let dock = self.dock(banner, gone, window, cx);
        let chat = if self.read && !self.entries.is_empty() {
            let field = self.composer.read(cx).field().clone();
            // (Nothing was said here yet: why it works by itself comes under who it is.)
            let page = matches!(&self.entries[..], [Entry::Working(live)] if live.why.is_some()).then(|| self.bots_page(cx)).flatten();
            let list = self.list.docked_holding(body, dock, move |window, cx| {
                field.update(cx, |field, _| field.offer_room(window)).min(suggestion_room)
            });
            match page {
                Some(page) => div().relative().size_full().child(div().absolute().inset_0().pb(self.list.bottom_inset()).child(page)).child(list).into_any_element(),
                None => list.into_any_element(),
            }
        } else {
            div().size_full().child(div().size_full().pb(self.list.bottom_inset()).child(body)).child(dock).into_any_element()
        };
        // (Once its rows are laid out, a stretch is read on where they came near an end of it.)
        let read_on = self.back.is_some().then(|| {
            let view = cx.entity().downgrade();
            gpui::canvas(move |_, _, cx| {
                cx.defer(move |cx| { view.update(cx, |this, cx| this.read_on(cx)).ok(); });
            }, |_, _, _, _| {}).absolute().size_0()
        });
        div()
            .debug_selector(|| "conversation-page".into())
            .key_context("ConversationPage")
            .on_action(cx.listener(Self::find))
            .on_key_down(cx.listener(Self::transcript_keys))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.queue_dragging.is_some() && cx.has_active_drag() {
                    cx.stop_active_drag(window);
                    this.cancel_queue_drag(cx);
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            // The transcript fills the height and scrolls under the composer, which floats over
            // its bottom; the list's end is padded by the composer's height, as it's measured.
            .children(self.ended_banner())
            .child(div().relative().flex_1().min_h_0().child(chat).children(read_on).children(find))
            .children(self.selection_card(cx))
            .children(self.quoting.reply_box(&self.selection, &self.composer, cx))
    }
}

impl ConversationView {
    fn continue_on(&mut self, end: &str, action: &StopAction, cx: &mut Context<Self>) {
        match action {
            StopAction::OpenAccounts { .. } => self.composer.update(cx, |composer, cx| composer.take_model_action(cx)),
            StopAction::SignInAgain { side, account, .. } => self.composer.update(cx, |composer, cx| composer.show_account(side, account, cx)),
            StopAction::UseModel { model, .. } => self.composer.update(cx, |composer, cx| composer.pick(model.clone(), cx)),
            StopAction::GoBack { account, .. } => {
                let (client, account, end) = (self.client.clone(), account.clone(), end.to_owned());
                let sending = cx.background_spawn(async move { client.early_versions(&account, "back") });
                cx.spawn(async move |this, cx| {
                    let answer = sending.await;
                    this.update(cx, |this, cx| {
                        this.went_back = Some((end, answer.map_err(|error| kuvo_box::accounts::said(&error))));
                        cx.notify();
                    }).ok();
                }).detach();
            }
        }
    }

    /// Over a conversation on a rented computer whose plan ended: its one calm banner, in its box's
    /// words: its one way back, and Export Data where this app can export it.
    fn ended_banner(&self) -> Option<AnyElement> {
        let (_, rental, banner) = self.ended()?;
        let export = banner.export_label.clone().filter(|_| self.nearest.here() || !self.live).filter(|_| rental.export.as_ref().is_none_or(|export| export.state == "saved"));
        let (client, id, name) = (self.nearest.clone(), rental.id.clone(), banner.file_name.clone());
        let words = rental.export.as_ref().filter(|export| export.state != "saved").map(|export| export.words.clone()).or_else(|| banner.words.clone());
        // (Without a price: its page and Plans say it.)
        let does = [(&banner.resubscribe_label, EndedDoes::Resubscribe), (&banner.billing_label, EndedDoes::Billing)];
        let back = does.into_iter().find_map(|(label, does)| Some((label.clone()?, does))).zip(self.bring_back.clone());
        let alone = back.is_none();
        // Its notice, standing on its own over the conversation's column.
        let actions = div()
            .flex()
            .items_center()
            .gap(space::S2)
            .children(export.map(|label| {
                let button = Button::new("conversation-sandbox-export", label).size(ButtonSize::Small);
                let button = if alone { button.primary() } else { button.ghost() };
                div().debug_selector(|| "conversation-sandbox-export".into()).flex_none().child(button.on_click(move |_, _, cx| {
                    crate::computers::rental::export(client.clone(), id.clone(), name.clone(), false, cx);
                }))
            }))
            .children(back.map(|((label, does), bring_back)| {
                let sandbox = rental.id.clone();
                let selector = match does { EndedDoes::Resubscribe => "conversation-sandbox-resubscribe", EndedDoes::Billing => "conversation-sandbox-billing" };
                div().debug_selector(move || selector.into()).flex_none().child(Button::new(selector, label).size(ButtonSize::Small).primary().on_click(move |_, window, cx| bring_back(does, &sandbox, window, cx)))
            }));
        let notice = kuvo_ui::Notice::inline("conversation-sandbox-ended", Tone::Info, banner.title.clone()).icon(IconName::Cloud).detail_opt(words).callout().wraps().trailing(actions);
        Some(div().flex_none().w_full().flex().justify_center().px(space::S8).pt(space::S3).child(div().w_full().max_w(px(entries::COLUMN)).child(notice)).into_any_element())
    }

    /// The composer over the transcript's foot, and what's over it (`dock`): the conversation's
    /// notices with its composer's in the one slot (what's wrong with it, asks that couldn't be
    /// read, the queue's, what couldn't go), then what it asks you, as a card, then the block on the
    /// message box: that question folded, and the queue. A subagent that takes no messages has why in its place; the row stays
    /// under it.
    fn dock(&mut self, banner: Option<(String, Tone)>, gone: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut notices: Vec<kuvo_ui::Said> = Vec::new();
        // What's wrong with it, said once; it goes as soon as it's read again.
        let interrupted = self.interrupted() && !gone;
        if let Some((why, tone)) = banner.filter(|_| !interrupted || !self.connection_lost) {
            let why = if self.cached && !self.entries.is_empty() && !gone { format!("Showing a saved copy · {why}") } else { why };
            let said = kuvo_ui::Said::new("conversation-problem", tone, why);
            notices.push(match self.action_button(cx) {
                Some(button) => said.trailing(button),
                None if self.cached && !gone => said.trailing(self.retry_button(cx)),
                None => said,
            });
        } else if self.cached && self.away.is_none() && !interrupted && !self.entries.is_empty() {
            notices.push(kuvo_ui::Said::new("conversation-checking", Tone::Info, "Showing a saved copy · Checking for new messages…"));
        }
        // BOX-NEEDED: plain words for asks that couldn't be read (the box's raw error is shown).
        if !gone {
            notices.extend(AskCard::project_notice(&self.asks, cx));
        }
        if let Some(why) = self.asks_failed.clone().filter(|_| !gone) {
            notices.push(kuvo_ui::Said::new("asks-failed", Tone::Warning, why));
        }
        if let Some(why) = self.queue_failed.clone().filter(|_| !gone) {
            notices.push(kuvo_ui::Said::new("queue-failed", Tone::Warning, why));
        }
        // Its rented computer waking, where the user opened it: calm, in its box's words; once
        // given up on, with Try Again.
        notices.extend(crate::waking::said(&self.waking, "rental-wake", cx).filter(|_| !gone));
        // Its project being put on the computer it runs on: a line while it passes by itself, a
        // card over the composer where there's something to decide or fix.
        let (project_lines, project_cards) = if gone { Default::default() } else { crate::project_place::said(&self.project_place, cx) };
        notices.extend(project_lines);
        let retry = (self.problem.is_none() && self.away.is_some() || interrupted && (self.problem.is_none() || self.connection_lost)).then(|| self.retry_button(cx));
        notices.extend(self.composer.read(cx).notices_with_retry(retry, !self.entries.is_empty()));
        let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Chat, self.session.clone());
        let trip = self.moves.as_ref().filter(|_| !gone).and_then(|(moves, _)| {
            let shown = crate::trip::Shown { moves, place: &self.project_place, target: &target, client: &self.client, show_changes: self.show_changes.clone() };
            notices.extend(shown.line(cx));
            shown.card(cx)
        });
        let mut over: Vec<AnyElement> = trip.into_iter().chain(project_cards).collect();
        let composer = if gone {
            // (No composer: the notices alone, on the row's line.)
            crate::composer::row_saying(Vec::new(), notices, Vec::new(), None).into_any_element()
        } else {
            let asking = self.asks.read(cx).is_asking();
            self.composer.update(cx, |composer, cx| composer.set_asking(asking, cx));
            // Chief, with nothing to think with and nothing on its way: the sign-in, in the
            // composer's place.
            let chief_sign_in = self.chief.as_ref().and_then(|chief| crate::chief::sign_in(chief, cx));
            // (There's no model to say then: the row says its notices alone.)
            let bare_row = chief_sign_in.is_some() && self.refuses.is_none();
            let in_place = self.refuses.clone().map(|refuses| self.refused_bar(&refuses)).or(chief_sign_in);
            let sign_in = if in_place.is_none() { self.composer.update(cx, |composer, cx| composer.sign_in_bar(cx)) } else { None };
            let in_place = in_place.or_else(|| sign_in.map(IntoElement::into_any_element));
            // What takes more than a line is a card; every line stands in one block on the box.
            over.extend(crate::ask_card::open_over(&self.asks, cx));
            over.extend(self.composer.update(cx, |composer, cx| composer.full_access_card(cx)));
            let lines = crate::ask_card::on_box(&self.asks, cx).into_iter().chain(self.import_reminder_view(cx)).chain(self.queue_view(cx));
            over.extend(kuvo_ui::OnBox::new().children(lines).any().map(IntoElement::into_any_element));
            match in_place {
                Some(in_place) => {
                    let row = if bare_row {
                        crate::composer::row_saying(Vec::new(), notices, Vec::new(), None).into_any_element()
                    } else {
                        self.composer.update(cx, |composer, cx| composer.row(notices, window, cx))
                    };
                    div().debug_selector(|| "composer-in-place".into()).track_focus(&self.in_place).w_full().min_h_0().flex().flex_col().child(in_place).child(row).into_any_element()
                }
                None => {
                    let row = self.composer.update(cx, |composer, cx| composer.row(notices, window, cx));
                    crate::composer::dock::with_row(self.composer.clone(), row)
                }
            }
        };
        crate::composer::dock::dock("conversation-composer-stack", &self.list, over, composer, cx)
    }
}

impl crate::composer::dock::Transcript for ConversationView {
    fn selection(&self) -> &SelectionState {
        &self.selection
    }

    fn copy(&mut self, action: &selection::Copy, window: &mut Window, cx: &mut Context<Self>) {
        ConversationView::copy(self, action, window, cx)
    }

    fn select_all(&mut self, action: &selection::SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        ConversationView::select_all(self, action, window, cx)
    }

    fn menu(view: &Entity<Self>, window: &mut Window, cx: &mut App) -> Entity<Menu> {
        ConversationView::transcript_menu(view, window, cx)
    }
}

/// Whether a read was refused for the box's coding agents' state (said once, over the composer).
fn about_agents(error: &kuvo_box::Error) -> bool {
    error.refusal().is_some_and(kuvo_box::Refusal::about_agents)
}

/// A subagent that takes no messages: why, in its box's words, and the conversation that started
/// it, by its id and title, where there's one to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refuses {
    pub note: String,
    pub parent: Option<(String, String)>,
}

/// What a sent file's tile says when it couldn't be opened: gone, or why not in plain words.
pub fn sent_file_trouble(error: &crate::open_shown::OpenShownError) -> crate::composer::tiles::Trouble {
    use crate::composer::tiles::Trouble;
    use crate::open_shown::OpenShownError;
    match error {
        OpenShownError::Box(kuvo_box::Error::NotFound) => Trouble::Missing,
        // (Its computer didn't answer, or answered it couldn't now: worth trying again.)
        OpenShownError::Box(kuvo_box::Error::NotRunning(_) | kuvo_box::Error::Unreachable(_)) => Trouble::Failed { why: "Couldn’t open this file: its computer didn’t answer.".into(), again: true },
        OpenShownError::Box(error) if kuvo_box::boxes::wake_failed(error) => Trouble::Failed { why: format!("Couldn’t open this file. {error}"), again: true },
        OpenShownError::Box(error) if error.status().is_some_and(|status| status >= 500) => Trouble::Failed { why: "Couldn’t open this file. Try again in a moment.".into(), again: true },
        // (Nothing here opens it, or its computer won't give it: trying again wouldn't help.)
        _ => Trouble::Failed { why: "This file can’t be opened here.".into(), again: false },
    }
}

#[cfg(test)]
mod sent_file_trouble_tests {
    use super::sent_file_trouble;
    use crate::composer::tiles::Trouble;
    use crate::open_shown::OpenShownError;

    // A sent file that couldn't be opened says why on its tile (#5557): gone, worth trying again
    // (its computer didn't answer), or not (nothing here opens it).
    #[test]
    fn an_open_that_failed_says_whether_to_try_again() {
        assert_eq!(sent_file_trouble(&OpenShownError::Box(kuvo_box::Error::NotFound)), Trouble::Missing);
        assert!(matches!(sent_file_trouble(&OpenShownError::Box(kuvo_box::Error::Unreachable("gone".into()))), Trouble::Failed { again: true, .. }));
        assert!(matches!(sent_file_trouble(&OpenShownError::Io(std::io::Error::other("no app"))), Trouble::Failed { again: false, .. }));
    }
}

#[cfg(test)]
mod returning_tests;

#[cfg(test)]
mod find_tests;
