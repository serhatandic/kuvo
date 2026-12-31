//! A stand-in box, for running the app, its shots and its tests without a real one: a made-up Mac's
//! box with realistic sessions in a few projects and chats, conversations with tool steps and code,
//! one session at work, and enough history in one to page back through. It lives in this process, as
//! a [`Transport`] answering the routes the app uses the way a box answers them (its session list
//! and its events, the engine's messages and events, `typed`, `send`, the models), so the app's
//! client code runs as it would against a box. Nothing real is reached: no file, process or port.
//!
//! With [`Replies::Live`] (the app's `--stand-in`), a message sent gets an answer streamed back a
//! word at a time, as the engine streams one. Tests use [`Replies::Never`], so nothing happens on a
//! clock, and read what was sent with [`StandIn::seen`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, Read};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use crate::time::now_ms;

pub mod activity_cases;
pub mod activity_many;
pub mod areas;
mod bell;
pub mod bot_import;
mod bot_notes;
pub mod bots;
pub mod browser;
pub mod cloud;
mod contract;
pub mod ended;
pub mod first_jobs;
pub mod first_run;
pub mod permissions;
pub mod proposals;
mod shown;
mod sleeping;
pub mod pulls;
pub mod git;
pub mod moves;
mod trips;
pub mod insights;
mod group_chats;
pub mod landing;
mod library;
pub mod marketplace;
mod mentions;
mod pages;
pub mod panel;
pub mod readme;
pub mod queue;
mod search;
pub mod settings;
pub mod sign_in_waits;
pub mod terminals;
pub mod usage_rows;
pub mod work_bars;
mod worded;

#[expect(dead_code, reason = "The stand-in shares the queue’s wording but never runs commands or serves older clients.")]
#[path = "../../../box/crates/kuvo_engine/src/queue/actions.rs"]
mod waiting;

use kuvo_box::Result;
use kuvo_box::transport::{Closer, Request, Response, Socket, SocketMessage, SocketOut, Stream, Transport};
use serde_json::{Value, json};

/// Whether a message sent gets an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replies {
    /// Streamed back on a timer, as an engine would (the app run against the stand-in).
    Live,
    /// None: nothing happens by itself (tests and shots).
    Never,
}

/// A request the stand-in was sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub body: Option<Value>,
}

/// What a conversation's follower follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Followed {
    BotImport,
    ProjectStarts,
    ProjectChoices,
    Wakes,
    Outputs,
    OutputPictures,
    Asks,
    Queue,
    Suggestion,
}

/// The stand-in box. Cheap to clone: clones share it.
#[derive(Clone)]
pub struct StandIn {
    inner: Arc<Inner>,
}

/// The rows drawn in the open update card, including the answers from individual computers.
pub fn update_card(workspace: &crate::workspace::Workspace, cx: &gpui::App) -> Option<(String, Vec<crate::workspace::FleetRow>)> {
    workspace.updates_menu(cx).map(|menu| (menu.heading.title, menu.rows))
}

struct Inner {
    state: Mutex<State>,
    replies: Replies,
    /// Whole Settings tabs: answers held back (`settings/tabs.rs`).
    gate: settings::tabs::Gate,
}

#[derive(Default)]
struct State {
    at: u64,
    /// The server behind this transport can change before the new one answers.
    generation: u64,
    /// What it says of removing Kuvo from its computer (`kuvo/removal`, #5111), and whether a
    /// removal was asked: none, it doesn't describe one.
    removal: Option<Value>,
    project_starts: HashMap<String, Value>,
    projects_closed: bool,
    project_refusal: Option<u16>,
    removal_asked: Option<Value>,
    /// It stands in for a box on another computer.
    elsewhere: bool,
    /// It answers as a box newer than today's (`StandIn::newer_than_today`).
    newer: bool,
    /// Its name, where it isn't the sample's own.
    name: Option<String>,
    /// The boxes of your other computers it reaches, by key.
    peers: HashMap<String, StandIn>,
    /// A retained client sees the same connection until the peer is replaced, as with Boxes.
    transport: std::sync::Weak<StandIn>,
    /// Your computers that sleep, and their wakes (`sleeping.rs`).
    sleeping: sleeping::Sleeping,
    /// It serves the setup's lists (`line.setup-lists`): its own rows and its peers'.
    setup_lists: bool,
    /// Its lists are behind your other computers': it finds a conversation there only where it's
    /// told which computer to ask (`StandIn::setup_lists_behind`).
    setup_lists_behind: bool,
    /// Its lists say neither what to call a row nor Chats and Pinned, as a box's before it did.
    older_lists: bool,
    /// What else its `kuvo/info` says, by name (none: as a box before them).
    info_says: serde_json::Map<String, Value>,
    /// Why it won't look for an update when asked.
    checks_refused: Option<String>,
    /// What a refused save says beside the change still held (none: as a box before).
    edit_note: Option<String>,
    /// The newest page it carried of each conversation on another computer, by computer and
    /// session: answered, as its last copy, while that computer is away (`line.kept-conversation`).
    carried: HashMap<(String, String), Value>,
    delivery_waiting: Vec<(String, String, Value)>,
    delivery_done: HashSet<String>,
    /// How each peer stands in the setup's lists, by key (none: answering): away since when, and
    /// whether only to switch to a new release.
    setup_standing: HashMap<String, (f64, bool)>,
    /// When a computer switching to a new release should be back, as its box reckons it.
    setup_back_at: HashMap<String, f64>,
    /// Rows of computers it keeps a last copy of but reaches no box of, as the setup's list says
    /// them (`kuvo/setup/sessions/events` sessions).
    setup_kept: Vec<Value>,
    /// Its merged list names other computers' projects only by their sessions, no record of
    /// their own (as while a list syncs).
    setup_projects_unrecorded: bool,
    older: bool,
    move_scenario: Option<moves::Scenario>,
    /// The sessions its bot Mira can take along, as its places say them (`companions`).
    move_sessions: Option<Value>,
    /// The same as others keep them while it sleeps (none: they only know that it has some).
    move_sessions_kept: Option<Value>,
    /// What's said of them once it's there.
    moved_with: Option<String>,
    /// It refuses a move, in these words.
    moves_refused: Option<String>,
    /// Projects' sessions can go to its other computers (`trips`).
    trips: Option<trips::Trips>,
    /// It's from before worktrees were put away (Storage has other rows).
    before_room: bool,
    /// What its search answers beside its own sessions.
    search: search::Search,
    /// What its `kuvo/info` leaves out of what this app draws (a box behind on those features).
    lacks: Vec<String>,
    running_release: Option<Value>,
    /// It answers a bot's job fields with a bare 404 though it says it has them.
    job_edits_unanswered: bool,
    /// Its main computer is older than `vault.run`: a Vault Add that says who may use it is
    /// refused, as the box refuses it then.
    vault_main_older: bool,
    /// The receipts of a request to save that came, where none is ever taken: it waits for the copy,
    /// then says the request ran out.
    vault_untold: Option<usize>,
    /// Its Vault refuses every Add, saying this (a 409: it changed, or its files were tampered with).
    vault_refuses: Option<(u16, String)>,
    /// Why Remove Project can't delete a project's folder now, where it can't (`deleteFolder.can`).
    folders_kept: Option<String>,
    /// Why it can't mark conversations read now, where it can't (Mark Everything as Read refused).
    reads_refused: Option<Response>,
    /// An older OpenCode conversation not yet imported into the portable store.
    unread_before_import: HashSet<String>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// An older box whose directory watch missed a read write: its inventory keeps the old mark.
    stale_after_read: HashSet<String>,
    stale_unread: HashMap<String, Value>,
    /// It doesn't answer (asleep, off, offline): every request fails.
    down: bool,
    /// Its process is gone: nothing answers, and this computer says it isn't running.
    stopped: bool,
    /// It runs and gives no answer (`set_hung`).
    hung: bool,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It's from before it took the release its app carries the moment its work ended, saying how
    /// that stands itself (no `computers.update.here`): the app brings it up with its installer.
    before_update_here: bool,
    /// The release its Help's What's New is for, where a test or shot names one (else 0.8.0).
    news: Option<Value>,
    feedback_draft: Option<Value>,
    feedback_offline: bool,
    feedback_unread: bool,
    feedback_versionless: bool,
    /// Conversations its list knows as the coding agents' (`place: agents`), not its engine's.
    agent_sessions: BTreeSet<String>,
    /// It's from before Find looked through a conversation on its computer.
    before_find: bool,
    /// A long conversation's messages as its page says them, until one of them changes.
    worded: Option<(String, Vec<Value>)>,
    sessions_down: bool,
    sessions: BTreeMap<String, Value>,
    projects: BTreeMap<String, Value>,
    /// Each conversation's engine messages, oldest first.
    messages: HashMap<String, Vec<Value>>,
    running: HashSet<String>,
    /// The turn each is in, where the box says it (`queue.stop.turn`).
    turns: HashMap<String, String>,
    models: HashMap<String, Value>,
    /// Open followed routes: the session list's and the engine's events, by an id of their own.
    lists: HashMap<u64, Sender<String>>,
    /// Those following what waits on you (`kuvo/waiting/events`), told as the list changes; and
    /// those following your computers (`kuvo/computers/events`), which stay as they are.
    waits: HashMap<u64, Sender<String>>,
    computers: HashMap<u64, Sender<String>>,
    usage_followers: HashMap<u64, Sender<String>>,
    /// Those following a conversation's asks or queue (`…/asks/events`, `…/queue/events`): its
    /// session, which, and where its lines go.
    followers: HashMap<u64, (String, Followed, Sender<String>)>,
    events: HashMap<u64, Sender<String>>,
    next: u64,
    seen: Vec<Seen>,
    /// Sends answered as an engine that's gone away answers them (`503`).
    sends_fail: bool,
    /// What it says, refusing every message sent (a 4xx: asking again gives the same answer).
    sends_refused: Option<String>,
    /// What it says turning an edited message down (`edit-resend`), while it does.
    edits_refused: Option<String>,
    /// Files on its computer that `kuvo/file` serves, by path.
    files: HashMap<String, Vec<u8>>,
    /// Its copy of a message sent leaves out the files that came with it (a box that lost them).
    drops_files: bool,
    /// No model runs here: a new session starts on none.
    nothing_runs: bool,
    /// What it says of a session's model, where a test has said otherwise.
    model_states: HashMap<String, Value>,
    sign_in_waits: sign_in_waits::Waits,
    /// What each session's `data.context` says (`{used, window?, summarizeAt?}`), where a test said.
    contexts: HashMap<String, Value>,
    summarize: HashMap<String, Value>,
    summary_replies: HashMap<(String, String), Value>,
    /// The coding agents' bridge can't say its models now (it's starting again).
    agents_unknown: bool,
    /// Your starred models, as `kuvo/models/starred` keeps them.
    starred: Vec<Value>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It lists its bots without their words (a box before `line`, `mark` and `modelWords`).
    bots_unworded: bool,
    /// More models besides, from other providers (a box with hundreds: shots and timings).
    more_models: usize,
    /// Your Claude Code accounts (name, plan), the agent's own sign-in first; none: as before.
    claude_accounts: Vec<(String, Option<String>)>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It keeps no stars (a box before `models.starred`).
    no_stars: bool,
    /// Codex is signed in: its models, with their speeds, are offered too.
    codex: bool,
    /// Grok Build is signed in: its models are offered too.
    grok_build: bool,
    /// Antigravity's models are offered, each named with its agent.
    antigravity: bool,
    /// A model with a long name is offered too (a tight composer's chip).
    long_name: bool,
    /// The speed picked for each provider (`kuvo/models/speed`; null: Standard).
    speeds: BTreeMap<String, Value>,
    /// Its sessions' models can't be read now (`503`).
    models_fail: bool,
    offered_override: Option<Value>,
    /// How the lines under its lists of models stand (`kuvo/models/look`). None: it can't look.
    look: Option<Value>,
    /// How they stand once a person asks.
    look_pressed: Option<Value>,
    /// What each conversation waits on you for, as the box words it (`kuvo/sessions/<id>/asks`).
    asks: HashMap<String, Vec<Value>>,
    /// The next prompt it suggests in each conversation: the answer it's for, and its words.
    suggestions: HashMap<String, (String, String)>,
    /// It's from before there were any (`sessions.suggestion`).
    no_suggestions: bool,
    /// Why the picked model makes no suggestions here, in Settings: its words, and its Sign In.
    suggestions_stopped: Option<(String, Option<Value>)>,
    /// The answered proposals' cards, for Show Again; and how the next answer to one is turned down.
    proposals_kept: HashMap<String, Value>,
    /// What agents did at once and can be taken back, by conversation (`undos` beside its asks).
    undos: HashMap<String, Vec<Value>>,
    /// The bot and its job before each change of one, by the change.
    jobs_before: HashMap<String, (String, String)>,
    proposal_refused: Option<(u16, String, Option<String>)>,
    /// Each conversation's queue, in the order the box shows it (`kuvo/sessions/<id>/queue`).
    queues: HashMap<String, Vec<Value>>,
    /// Each session's project being put on another computer, as its page carries it (`project`).
    placed: HashMap<String, Value>,
    /// What was asked of placements (`kuvo/projects/…`), in order: `{route, body}`.
    project_calls: Vec<Value>,
    /// The projects a session can start in on each other computer, by its key, as this box lists
    /// them (`kuvo/projects/startable`); one not listed is away.
    startable: HashMap<String, Value>,
    /// The files each message waiting went with, as they were sent (`{uri, name}`), by its id.
    queued_files: HashMap<String, Vec<Value>>,
    /// The conversations whose queue a Stop holds until Resume.
    paused: HashSet<String>,
    /// Messages open for editing (`queue.edit`): held at turn end until saved or cancelled.
    editing: HashSet<(String, String)>,
    /// Why each session's queue waits, as its box says it (an engine being updated).
    queue_lines: HashMap<String, String>,
    /// The usage limit each queue is held at, as a box says it.
    queue_limits: HashMap<String, Value>,
    /// What waits for the person after a limit reset, as a box from #5631 says it.
    queue_waits: HashMap<String, Value>,
    /// What each session's queue says over it in each state (`bar`), as a box from #5616 says it.
    queue_bars: HashMap<String, Value>,
    /// The conversations whose agent takes nothing partway through its turn.
    reads_at_the_end: HashSet<String>,
    /// Steer and Send Now as each was asked (`steer <id>`, `now <id>`), in order.
    queue_asked: Vec<String>,
    /// Hold renewals as each was asked (`renew <id>`), in order.
    queue_renewed: Vec<String>,
    /// Its repositories and folders.
    git: Option<git::Git>,
    /// Those following a folder's changed files (`kuvo/git/files/events`): the folder, and where its
    /// lines go.
    git_followers: HashMap<u64, (String, Sender<String>)>,
    /// Those following Accounts on all your computers (`kuvo/settings/every-account/events`).
    accounts_followers: HashMap<u64, Sender<String>>,
    /// How it answers for the app's areas, and the moment its samples are made at.
    areas: areas::Areas,
    /// What was handed over (`kuvo/library`).
    library: library::Library,
    /// The setup's bell, as the box keeps it (`notices.retained`).
    bell: bell::Bell,
    /// Bringing bots over from another bot app (`bots.import`).
    bot_import: bot_import::BotImport,
    /// The Marketplace: the catalog, and what the setup added (`kuvo/marketplace`).
    marketplace: marketplace::Market,
    catalog_unavailable: bool,
    made: Option<f64>,
    /// Its accounts, sign-ins and settings.
    settings: settings::Settings,
    /// Its bots.
    bots: bots::Bots,
    wakes: HashMap<String, Value>,
    outputs: HashMap<String, Vec<Value>>,
    /// How each computer answered for a conversation's outputs (`computers`), where set.
    output_computers: HashMap<String, Value>,
    output_kind_filter: bool,
    output_bytes: HashMap<String, Vec<u8>>,
    /// Its Work Queue.
    queue: queue::Queue,
    /// The group chat it has.
    live_group_chat: Option<Value>,
    /// More of them in the list: each a summary.
    group_chat_rows: Vec<Value>,
    group_chat_held: Option<String>,
    group_chat_refuses: Option<String>,
    /// What a member did for one of its messages, newest first; none: it isn't found.
    /// Those following its bots (`kuvo/bots/events`).
    bots_followers: HashMap<u64, Sender<String>>,
    /// What it says for a first run.
    first_run: first_run::FirstRun,
    permissions: permissions::Permissions,
    /// Sessions currently held because they are moving to another computer, with the box's words.
    held_sessions: HashMap<String, String>,
    /// Sessions archived by the engine itself (`time.archived`), which only it can unarchive.
    engine_archived: HashSet<String>,
    /// Removed worktrees whose uncommitted changes were kept for Restore Worktree.
    kept_worktree_changes: HashSet<String>,
    /// Sessions with a manual compaction queued to run when the current turn ends.
    pending_compacts: HashSet<String>,
    /// Its modes, and what runs for each conversation besides its turn.
    work_bars: work_bars::WorkBars,
    /// The side panel's own answers: files found, a command's output, subagents, side chats.
    panel: panel::Panel,
    /// How each new session was asked to start: in a worktree, and its mode.
    starts: Vec<Value>,
    /// Its engine's terminals.
    terminals: terminals::Terminals,
    /// Its browser, live (a machine's box's).
    browser: browser::Browser,
}

pub const NAME: &str = "Stand-in Mac";
pub const HOME: &str = "/Users/sam";


const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;

/// What the stand-in's group chat waits for.
#[derive(Clone, Copy, PartialEq)]
pub enum GroupWaits {
    /// The session, which has work of its own first.
    Task,
    /// The session's computer.
    Computer,
    /// The session's usage limit.
    Limit,
    /// The session, whose turn shows what it does.
    Turn,
    /// Its leader, where one other bot could lead.
    Leader,
    /// Its leader, where you choose from more.
    Leaders,
    /// A new leader: its own couldn't go on.
    FailedLeader,
    /// The computer it's kept on.
    Host,
}

impl StandIn {
    /// The stand-in with its sample sessions, as they'd be `now` (ms since 1970).
    pub fn new(replies: Replies) -> StandIn {
        StandIn::at(replies, now_ms())
    }

    pub fn at(replies: Replies, now: f64) -> StandIn {
        let stand_in = StandIn { inner: Arc::new(Inner { state: Mutex::new(State { at: 1, next: 1, ..State::default() }), replies, gate: Default::default() }) };
        stand_in.fill(now);
        let devbox = StandIn::machine(replies, "devbox");
        devbox.fill_machine(now);
        stand_in.add_peer("key_devbox", devbox);
        stand_in
    }

    /// A running summary for the screenshot fixture.
    pub fn running_compaction(&self) {
        let mut state = self.state();
        state.running.insert("ses_recipes".into());
        state.sessions.get_mut("ses_recipes").unwrap()["running"] = json!(true);
        state.messages.get_mut("ses_recipes").unwrap().push(json!({
            "type": "compaction", "id": "msg_cmp_running", "status": "running",
            "time": {"created": 1_794_650_000_000.0}, "title": "Summarizing the conversation…",
            "workingTitle": "Summarizing the conversation…"
        }));
    }

    /// What runs on the stand-in's machine: a project with a lead's session at work and one
    /// finished, each with a short conversation.
    fn fill_machine(&self, now: f64) {
        let mut state = self.state();
        state.made = Some(now);
        let billing = "/home/sam/billing".to_owned();
        state.projects.insert(billing.clone(), json!({ "name": "Billing", "updated": now - 4.0 * MINUTE }));
        for (id, title, ago, running) in [("ses_releases", "Plan this week’s releases", 4.0 * MINUTE, true), ("ses_invoices", "Reconcile the invoices export", 6.0 * HOUR, false)] {
            let mut facts = json!({ "kind": "project", "directory": billing, "project": billing, "title": title, "created": now - ago - HOUR, "updated": now - ago });
            if running {
                facts["running"] = json!(true);
                state.running.insert(id.to_owned());
            }
            state.sessions.insert(id.to_owned(), facts);
            state.models.insert(id.to_owned(), json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
        }
        let t = now - 10.0 * MINUTE;
        state.messages.insert(
            "ses_releases".into(),
            vec![
                user("msg_d1", t, "What’s left before Thursday’s release?"),
                json!({ "type": "assistant", "id": "msg_d2", "time": { "created": t + 1000.0, "completed": t + 9000.0 }, "agent": "build", "finish": "stop", "content": [
                    { "type": "text", "text": "Three things are still open:\n\n- the invoice export’s rounding fix, in review\n- the migration for the new tax table\n- release notes" }
                ] }),
            ],
        );
        let t = now - 7.0 * HOUR;
        state.messages.insert(
            "ses_invoices".into(),
            vec![
                user("msg_i1", t, "Does the export match the ledger for October?"),
                json!({ "type": "assistant", "id": "msg_i2", "time": { "created": t + 1000.0, "completed": t + 9000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "It does now: 1,204 rows on both sides, and the totals agree to the cent." }] }),
                json!({ "type": "idle", "id": "msg_i3", "time": { "created": t + 9000.0 }, "outcome": "succeeded" }),
            ],
        );
    }

    /// One of your machines' boxes, as this app reaches it from another computer: a Linux
    /// machine with settings of its own (its browser's, one account).
    pub fn machine(replies: Replies, name: &str) -> StandIn {
        let stand_in = Self::empty(replies);
        {
            let mut state = stand_in.state();
            state.elsewhere = true;
            state.name = Some(name.to_owned());
            state.settings.set_browser("searchEngine", json!("google"));
            state.settings.set_browser("never", json!(["staging.example"]));
        }
        stand_in
    }

    /// It serves the setup's lists across your computers (`line.setup-lists`), as a box of this
    /// release does: its own rows, and its other computers'.
    pub fn share_setup_lists(&self) {
        self.state().setup_lists = true;
    }

    /// Its lists are behind your other computers' from here on: where a conversation there is, it
    /// says only to one naming that computer (`location?computer=`), and else that it's gone.
    pub fn setup_lists_behind(&self) {
        self.state().setup_lists_behind = true;
    }

    /// Its lists leave a client to name what has no title or name, and to put Chats in order, as a
    /// box's did before it said them.
    pub fn lists_as_before(&self) {
        self.state().older_lists = true;
    }

    /// One round of the stand-in box's background delivery, advanced by the test.
    pub fn delivery_round(&self) {
        loop {
            let (computer, session, draft, peer) = {
                let state = self.state();
                let Some((computer, session, draft)) = state.delivery_waiting.first() else { return; };
                let Some(peer) = state.peers.get(computer) else { return; };
                (computer.clone(), session.clone(), draft.clone(), peer.clone())
            };
            let sent = Transport::send(&peer, &send_request(&session, &draft));
            if !sent.is_ok_and(|response| response.is_success()) { return; }
            let mut state = self.state();
            state.delivery_done.insert(draft["id"].as_str().unwrap().to_owned());
            state.delivery_waiting.retain(|(key, _, saved)| key != &computer || saved["id"] != draft["id"]);
        }
    }

    /// Another computer in the setup's lists goes away (`since`: when its last copy came), only
    /// to switch to a new release where `updating`.
    pub fn setup_away(&self, key: &str, since: f64, updating: bool) {
        self.state().setup_standing.insert(key.to_owned(), (since, updating));
    }

    /// Its merged list gives other computers' projects no records, only their sessions.
    pub fn setup_projects_unrecorded(&self) {
        self.state().setup_projects_unrecorded = true;
    }

    /// Another computer in the setup's lists answers again.
    pub fn setup_present(&self, key: &str) {
        self.state().setup_standing.remove(key);
    }

    /// A computer switching to a new release should be back at `at`, as its box reckons it.
    pub fn setup_back_at(&self, key: &str, at: f64) {
        self.state().setup_back_at.insert(key.to_owned(), at);
    }

    /// A computer it reaches no box of, as its last copy in the setup's lists has it: these sessions.
    pub fn setup_kept(&self, rows: Vec<Value>) {
        self.state().setup_kept = rows;
    }

    /// The setup's sessions and projects, as `kuvo/setup/sessions/events` says them.
    fn setup_sessions(&self) -> Value {
        let state = self.state();
        let here = json!({ "id": "key_stand_in", "name": state.name() });
        let rows = |line: &Value, computer: &Value, standing: Option<(f64, bool)>, local: bool| -> (Vec<Value>, Vec<Value>) {
            // (As a box says it: one only switching to a new release isn't away, but updating.)
            let away = standing.is_some_and(|(_, updating)| !updating);
            let mut origin = json!({ "computer": computer, "away": away });
            match standing {
                Some((_, true)) => origin["updating"] = json!(true),
                Some((since, false)) => origin["lastSeen"] = json!(since),
                None => {}
            }
            if local {
                origin["here"] = json!(true);
            }
            let with = |mut row: Value| {
                for (key, value) in origin.as_object().unwrap() {
                    row[key] = value.clone();
                }
                row
            };
            let sessions = line["sessions"].as_object().into_iter().flatten().map(|(id, facts)| with(json!({ "id": id, "facts": facts, "actions": if away { json!([]) } else { json!(["open", "manage"]) } }))).collect();
            let projects = line["projects"].as_object().into_iter().flatten().map(|(directory, facts)| with(json!({ "directory": directory, "facts": facts }))).collect();
            (sessions, projects)
        };
        let (mut sessions, mut projects) = rows(&state.line(true), &here, None, true);
        let peers: Vec<(String, StandIn)> = state.peers.iter().map(|(key, peer)| (key.clone(), peer.clone())).collect();
        let standing = state.setup_standing.clone();
        sessions.extend(state.setup_kept.iter().cloned());
        let read = state.sleeping.reads.clone();
        drop(state);
        for (key, peer) in peers {
            let (mut line, name) = { let peer = peer.state(); (peer.line(true), peer.name()) };
            sleeping::count_reads(&read, &key, &mut line["sessions"]);
            let (more, more_projects) = rows(&line, &json!({ "id": key, "name": name }), standing.get(&key).copied(), false);
            sessions.extend(more);
            projects.extend(more_projects);
        }
        json!({ "sessions": sessions, "projects": projects })
    }

    /// Where a new session can run, as `kuvo/setup/runs-on/events` says it: this computer, then
    /// its peers, an away one with when it was last seen (one asleep on standby isn't away: it's
    /// woken for what's started there).
    fn runs_on(&self) -> Value {
        let state = self.state();
        let mut computers = vec![json!({ "computer": { "id": "key_stand_in", "name": state.name() }, "here": true, "offered": { "models": [], "known": { "engine": true, "agents": true } }, "agents": [] })];
        let mut peers: Vec<(String, StandIn)> = state.peers.iter().filter(|_| !state.areas.computers_alone).map(|(key, peer)| (key.clone(), peer.clone())).collect();
        peers.sort_by(|a, b| a.0.cmp(&b.0));
        let standing = state.setup_standing.clone();
        drop(state);
        for (key, peer) in peers {
            let name = peer.state().name();
            let mut row = json!({ "computer": { "id": key, "name": name }, "offered": { "models": [], "known": { "engine": true, "agents": true } }, "agents": [] });
            if let Some((since, updating)) = standing.get(&key) {
                row["away"] = json!(true);
                row["lastSeen"] = json!(since);
                if *updating {
                    row["updating"] = json!(true);
                }
            }
            computers.push(row);
        }
        json!({ "computers": computers })
    }

    fn merged_sessions(&self) -> Value {
        let mut listing = self.state().line(true);
        let rows = self.setup_sessions();
        let unrecorded = self.state().setup_projects_unrecorded;
        let on = |row: &Value, actions: Value| {
            let mut on = json!({
                "id": row["computer"]["id"], "name": row["computer"]["name"], "away": row["away"].as_bool().unwrap_or_default(),
                "updating": row["updating"].as_bool().unwrap_or_default(), "actions": actions,
            });
            if row["lastSeen"].is_number() {
                on["lastSeen"] = row["lastSeen"].clone();
            }
            on
        };
        for row in rows["projects"].as_array().into_iter().flatten().filter(|r| r["here"] != true && !unrecorded) {
            let (computer, directory) = (row["computer"]["id"].as_str().unwrap(), row["directory"].as_str().unwrap());
            let mut facts = row["facts"].clone();
            facts["on"] = on(row, json!([]));
            listing["projects"][format!("{computer}:{directory}")] = facts;
        }
        let mut elsewhere: Vec<(String, String, Value)> = Vec::new();
        for row in rows["sessions"].as_array().into_iter().flatten().filter(|r| r["here"] != true) {
            let id = row["id"].as_str().unwrap();
            if !listing["sessions"][id].is_null() { continue; }
            let mut facts = row["facts"].clone();
            if facts["kind"] == "project" {
                let directory = facts["project"].as_str().or_else(|| facts["directory"].as_str()).unwrap();
                let project = format!("{}:{directory}", row["computer"]["id"].as_str().unwrap());
                if listing["projects"][&project].is_null() && !unrecorded {
                    listing["projects"][&project] = json!({ "name": directory.rsplit('/').next(), "asking": 0, "working": 0, "shown": [id], "total": 1, "on": on(row, json!([])) });
                }
                facts["project"] = json!(project);
            }
            facts["on"] = on(row, row["actions"].as_array().map_or_else(|| json!(["open", "manage"]), |actions| json!(actions)));
            if facts["archived"] == json!(true) && matches!(facts["kind"].as_str(), Some("project" | "chat" | "bot")) {
                elsewhere.push((row["computer"]["id"].as_str().unwrap().to_owned(), id.to_owned(), facts.clone()));
            }
            listing["sessions"][id] = facts;
        }
        // (Each computer's archived sessions after this one's, newest first, as the box groups them.)
        elsewhere.sort_by(|a, b| a.0.cmp(&b.0).then(b.2["updated"].as_f64().unwrap_or(0.).total_cmp(&a.2["updated"].as_f64().unwrap_or(0.))));
        let mut groups: Vec<(String, Value)> = Vec::new();
        for (computer, id, facts) in elsewhere {
            let folder = facts["project"].as_str().or_else(|| facts["directory"].as_str()).unwrap_or_default();
            let directory = if facts["kind"] == "chat" { String::new() } else { folder.to_owned() };
            if let Some((_, group)) = groups.iter_mut().find(|(on, group)| *on == computer && group["directory"] == directory && group["kind"] == facts["kind"]) {
                group["sessions"].as_array_mut().unwrap().push(json!(id));
                continue;
            }
            let title = if facts["kind"] == "chat" { json!("Chats") } else { listing["projects"][&directory]["name"].clone() };
            let title = if title.is_null() { json!(directory.rsplit('/').next()) } else { title };
            groups.push((computer, json!({ "directory": directory, "title": title, "kind": facts["kind"], "sessions": [id] })));
        }
        listing["archivedGroups"].as_array_mut().unwrap().extend(groups.into_iter().map(|(_, group)| group));
        say_unread(&mut listing);
        if self.state().says_subs() { say_subs(&mut listing); }
        if !self.state().older_lists {
            say_shown(&mut listing, 'm');
        }
        listing
    }

    /// The box of another of your computers, as this one reaches it (`key`: its key in
    /// `kuvo/computers`): what a test changes or reads there.
    pub fn peer_box(&self, key: &str) -> Option<StandIn> {
        self.state().peers.get(key).cloned()
    }

    /// Another of your computers, `peer`, by its key.
    pub fn add_peer(&self, key: &str, peer: StandIn) {
        peer.is_peer_of(self, key);
        self.state().peers.insert(key.to_owned(), peer);
    }

    /// It reaches none of your other computers' boxes, as the app does for now against a real one.
    pub fn forget_peers(&self) {
        self.state().peers.clear();
    }

    /// Whether it can say its settings' sections (else 503, as a box that isn't answering).
    pub fn settings_readable(&self, readable: bool) {
        self.state().settings.pages_down = !readable;
    }

    /// The activity card's sections chosen, by id (the rest as a box shows them at first).
    pub fn set_activity_card(&self, chosen: &[(&str, bool)]) {
        self.state().settings.activity_card = chosen.iter().map(|(id, on)| ((*id).to_owned(), *on)).collect();
    }

    /// The activity card's sections as its box keeps them now, by id (those chosen).
    pub fn activity_card(&self) -> std::collections::BTreeMap<String, bool> {
        self.state().settings.activity_card.clone()
    }

    /// It's from before worktrees were put away.
    pub fn before_room(&self) {
        self.state().before_room = true;
    }

    /// A section added to its settings (`kuvo/settings`), with its page.
    pub fn add_settings_section(&self, section: Value, page: Value) {
        self.state().settings.add_section(section, page);
    }

    /// A tab with a computer's own rows, on this computer and devbox: Projects, with a switch, a
    /// choice and a list of folders whose items say which computer it is (`staging` on devbox,
    /// `bank` here), for what every tab does whatever it holds.
    pub fn with_projects(self) -> StandIn {
        let devbox = self.peer_box("key_devbox");
        for (each, folder) in [(Some(&self), "bank"), (devbox.as_ref(), "staging")] {
            let (section, page) = settings::projects(folder);
            each.into_iter().for_each(|each| each.add_settings_section(section.clone(), page.clone()));
        }
        self
    }

    /// A row of a section a test added has another value, as from another client meanwhile.
    pub fn set_added_row(&self, section: &str, row: &str, value: Value) {
        self.state().settings.set_added(section, row, &value);
    }

    /// Groups drawn after Settings › Usage's Notices, as the box sends its caps there.
    pub fn set_usage_groups(&self, groups: Vec<Value>) {
        self.state().settings.usage_groups = groups;
    }

    /// Its Agents section is listed (`kuvo/settings/agents`), as the real box answered it.
    pub fn show_agents(&self) {
        self.state().settings.agent_settings.on = true;
    }

    /// Its Vault is listed (`kuvo/settings/vault`), as the real box answered it for a machine.
    pub fn show_vault(&self) {
        self.state().settings.vault.on = true;
    }

    /// Its Vault's state, to change or read (locked, what its forms sent, what Show read).
    pub fn with_vault<T>(&self, work: impl FnOnce(&mut crate::stand_in::settings::vault::Vault) -> T) -> T {
        work(&mut self.state().settings.vault)
    }

    pub fn plan_notices(&self, view: std::result::Result<Value, u16>, pending: bool) {
        let mut state = self.state();
        state.settings.plan_notices = view;
        state.settings.plan_pending = pending;
    }

    /// What its pages say of the choices it shares with your other computers.
    pub fn set_everywhere(&self, change: impl FnOnce(&mut settings::Everywhere)) {
        change(&mut self.state().settings.everywhere);
    }

    /// An empty box: no projects, no sessions.
    pub fn empty(replies: Replies) -> StandIn {
        let areas = areas::Areas { empty: true, ..areas::Areas::default() };
        StandIn { inner: Arc::new(Inner { state: Mutex::new(State { at: 1, next: 1, areas, queue: queue::Queue::none(), ..State::default() }), replies, gate: Default::default() }) }
    }

    /// A box whose first minutes weren't had (`welcomed: false`), standing as `scenario` says: a
    /// computer that's new to Kuvo, or the sample box with its sessions and your computers.
    pub fn first_run(replies: Replies, now: f64, scenario: first_run::Scenario) -> StandIn {
        use first_run::Scenario;
        let stand_in = if matches!(scenario, Scenario::Crowded | Scenario::Running) { Self::at(replies, now) } else { Self::empty(replies) };
        {
            let mut state = stand_in.state();
            state.made = Some(now);
            state.settings.finishes = replies == Replies::Live;
            state.first_run.welcomed = false;
            state.first_run.free = true;
            state.settings.more_plans();
            match scenario {
                Scenario::Nothing => {
                    state.first_run.only_free = true;
                    state.first_run.no_folders = true;
                    state.first_run.jobs = Some(0);
                    state.settings.nothing_installed();
                }
                Scenario::Crowded => {}
                Scenario::Running => state.settings.all_well(),
                Scenario::Mixed => state.settings.agents_stand(&["claude-code", "codex-cli"], &["cursor"]),
                Scenario::AllReady => state.settings.agents_stand(&["claude-code", "codex-cli", "antigravity", "cursor", "opencode-agent"], &[]),
            }
        }
        stand_in
    }

    /// Whether its first minutes were had, as it says now.
    pub fn welcomed(&self) -> bool {
        self.state().first_run.welcomed
    }

    /// Changes what it says for them.
    pub fn set_first_run(&self, change: impl FnOnce(&mut first_run::FirstRun)) {
        change(&mut self.state().first_run);
    }

    /// What it says macOS allows the program it runs under, from now on.
    /// How its computer stands, changed (`kuvo/settings/computer`).
    pub fn set_computer(&self, change: impl FnOnce(&mut settings::Computer)) {
        change(&mut self.state().settings.computer);
    }

    /// How its computer stands now.
    pub fn computer(&self) -> settings::Computer {
        self.state().settings.computer.clone()
    }

    pub fn set_permissions(&self, change: impl FnOnce(&mut permissions::Permissions)) {
        change(&mut self.state().permissions);
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// A box from before the features required by the desktop app.
    pub fn held_older(replies: Replies) -> StandIn {
        let stand_in = Self::empty(replies);
        stand_in.state().older = true;
        stand_in
    }

    /// An older Linux machine reached remotely.
    pub fn held_machine(replies: Replies) -> StandIn {
        let stand_in = Self::held_older(replies);
        stand_in.set_elsewhere(true);
        stand_in
    }

    /// Change the compatibility answer without replacing the transport.
    pub fn set_older(&self, older: bool) {
        self.state().older = older;
    }

    /// Leaves these out of what its `kuvo/info` says it has: a box behind on them, used as it is.
    pub fn set_lacks(&self, lacks: &[&str]) {
        self.state().work_bars.counts_listed = lacks.contains(&kuvo_box::background::PAGES);
        self.state().lacks = lacks.iter().map(|name| (*name).to_owned()).collect();
    }

    /// Its `kuvo/info` says `name` too, as a box that words it does (`sendingOffer`, `answerFailed`).
    pub fn info_says(&self, name: &str, value: Value) {
        self.state().info_says.insert(name.to_owned(), value);
    }

    /// It won't look for an update when asked, and says `why`.
    pub fn refuses_checks(&self, why: &str) {
        self.state().checks_refused = Some(why.to_owned());
    }

    /// A save it refuses, the message gone to the agent, says `note` beside the change.
    pub fn note_refused_edits(&self, note: &str) {
        self.state().edit_note = Some(note.to_owned());
    }

    /// It has a reply you haven't read in `session` (its row's blue dot), since `at`.
    pub fn unread(&self, session: &str, at: f64) {
        let mut state = self.state();
        state.stale_unread.remove(session);
        if let Some(facts) = state.sessions.get_mut(session) {
            facts["unread"] = json!(at);
        }
        state.list_changed();
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// An unread legacy OpenCode conversation, imported only when its transcript is read.
    pub fn unread_before_import(&self, session: &str) {
        self.state().unread_before_import.insert(session.to_owned());
    }

    /// Its inventory can miss the change after this conversation was read.
    pub fn stale_after_read(&self, session: &str) {
        self.state().stale_after_read.insert(session.to_owned());
    }

    /// It refuses Mark Everything as Read, in these words.
    pub fn refuse_reads(&self, why: &str) {
        self.state().reads_refused = Some(answer(503, json!({"message": why})).unwrap());
    }

    /// It refuses Mark Everything as Read with an older server's or intermediary's raw answer.
    pub fn refuse_reads_as(&self, status: u16, body: &[u8]) {
        self.state().reads_refused = Some(Response { status, content_type: None, body: body.to_vec() });
    }

    /// Whether `session` has a reply you haven't read, as its box has it.
    pub fn is_unread(&self, session: &str) -> bool {
        self.state().sessions.get(session).is_some_and(|facts| facts.get("unread").is_some_and(|at| !at.is_null()))
    }

    /// Remove Project's choice to delete the folder too can't be picked, for this reason (an agent
    /// still working there, say), as its box says it.
    pub fn keep_project_folders(&self, why: &str) {
        self.state().folders_kept = Some(why.to_owned());
    }

    /// `session` had a worktree of its own, removed since; its changes are kept, and deleting it
    /// says they go too.
    pub fn keep_worktree_changes(&self, session: &str) {
        let folder = format!("/home/sam/.worktrees/{session}");
        self.set_facts(session, |facts| facts["directory"] = json!(folder));
        self.state().kept_worktree_changes.insert(folder);
    }

    /// The project at `directory` is gone from it.
    pub fn drop_project(&self, directory: &str) {
        self.state().projects.remove(directory);
    }

    /// It answers a bot's job fields with a bare 404 (as a way there that doesn't know the route
    /// would), though its `kuvo/info` says it has them: or answers them again.
    /// Its main computer is older than `vault.run` (see `vault_main_older`).
    pub fn vault_main_older(&self, older: bool) {
        self.state().vault_main_older = older;
    }

    /// What's saved for a request to save never reaches whoever asked (see `vault_untold`).
    pub fn vault_untold(&self) {
        self.state().vault_untold = Some(0);
    }

    /// Its Vault refuses every Add with `why` (see `vault_refuses`), or takes them again (`None`).
    pub fn vault_refuses(&self, why: Option<&str>) {
        self.state().vault_refuses = why.map(|why| (409, why.to_owned()));
    }

    /// Its Vault can't say whether an Add arrived: the main computer didn't answer.
    pub fn vault_unsure(&self) {
        self.state().vault_refuses = Some((503, "Your main computer can’t be reached.".to_owned()));
    }

    pub fn leave_job_edits_unanswered(&self, unanswered: bool) {
        self.state().job_edits_unanswered = unanswered;
    }

    /// Its process runs and gives no answer from now on, or answers again.
    pub fn set_hung(&self, hung: bool) {
        self.state().hung = hung;
    }

    /// Its server's process ends, or runs again.
    pub fn set_stopped(&self, stopped: bool) {
        self.state().stopped = stopped;
    }

    /// It stops answering (asleep, off, offline), or answers again.
    pub fn set_down(&self, down: bool) {
        self.state().down = down;
    }

    /// A new server at the same computer, as after switching releases.
    pub fn replace_server(&self) {
        self.state().generation += 1;
    }

    /// It keeps `count` messages for each computer that's away.
    pub fn messages_wait(&self, count: usize) {
        self.state().areas.messages_waiting = count;
    }

    /// Its computers that are away said they were going to sleep.
    pub fn away_asleep(&self, asleep: bool) {
        self.state().areas.asleep = asleep;
    }

    /// It lists your computer `key` as away (not heard from for a while), or as it was.
    pub fn set_away(&self, key: &str, away: bool) {
        let mut state = self.state();
        state.areas.away.retain(|each| each != key);
        if away {
            state.areas.away.push(key.to_owned());
        }
    }

    /// Whether Sessions can be read (else 500), independently of the other areas.
    pub fn sessions_readable(&self, readable: bool) {
        let mut state = self.state();
        state.sessions_down = !readable;
        if !readable {
            state.lists.clear();
        }
    }

    /// Whether its sessions work from the Work Queue, as `kuvo/work-queue/preferences` says.
    pub fn uses_work_queue(&self) -> bool {
        self.state().queue.use_work_queue
    }

    /// Whether its Work Queue can be read (else 503).
    pub fn queue_readable(&self, readable: bool) {
        self.state().queue.down = !readable;
    }

    /// Whether its Work Queue fails outright (500), as a real failure does.
    pub fn queue_broken(&self, broken: bool) {
        self.state().queue.broken = broken;
    }

    /// Its saved Work Queue is gone, and how that stands (`None`: it's there).
    pub fn queue_missing(&self, missing: Option<crate::stand_in::queue::Missing>) {
        self.state().queue.missing = missing;
    }

    /// Whether it has just started, its Work Queue and what waits on you not readable yet (503,
    /// as the box says them until its saved items are open).
    pub fn starting(&self, starting: bool) {
        let mut state = self.state();
        state.queue.starting = starting;
        state.areas.waiting_starting = starting;
    }

    pub fn work_item_fixture(&self, id: &str, fields: Value, file: Option<(&str, Vec<u8>)>) {
        let mut state = self.state();
        state.queue.item_fixture(id, fields);
        if let Some((name, bytes)) = file {
            state.files.insert(format!("kuvo/work-queue/items/{id}/files/{}", kuvo_box::paths::segment(name)), bytes);
        }
    }

    /// #231 with a note by everyone who may write one: you, a bot here (answered by you and by a
    /// session), a bot on a computer that's off, sessions of two coding agents (one with a very long
    /// name), a session whose computer doesn't say its agent, a bot no list has a look for, one
    /// that was deleted, and someone from outside.
    pub fn work_item_notes_by_everyone(&self) {
        let now = self.state().made.unwrap_or_default();
        for (session, agent) in [("ses_signup", "claude-code"), ("ses_limits", "codex-cli")] {
            self.set_facts(session, |facts| facts["agent"] = json!(agent));
        }
        self.change_bots(|bots| {
            for bot in bots.elsewhere.iter_mut().filter(|bot| bot["id"] == "bot_wren") {
                bot.as_object_mut().expect("a bot").remove("look");
            }
        });
        let by = |session: &str, name: &str| json!({ "session": session, "name": name });
        let note = |hours: f64, by: Value, text: &str| json!({ "at": now - hours * HOUR, "by": by, "text": text });
        let reply = |hours: f64, by: Value, text: &str| json!({ "at": now - hours * HOUR, "by": by, "text": text, "replyTo": now - 8.0 * HOUR });
        let long = "Fix the sign-up form wiping everything that was typed when the email is already taken, on every page that has the form, and check the password hint after it";
        self.work_item_fixture("wqi_231", json!({ "noteSequence": 0, "notes": [
            note(9., json!({ "user": true }), "The error copy should match the new tone guide."),
            note(8., by("ses_mira", "Mira"), "The email field keeps its value now. The browser clears the password field on purpose, so it says why under it."),
            reply(7.5, json!({ "user": true }), "Good. Does the plan they picked stay too?"),
            reply(7., by("ses_limits", "Rate limits per API key"), "It does: the form sends it with the rest."),
            note(6., by("ses_scout", "Scout"), "Checks are green on the release branch."),
            note(5., by("ses_signup", long), "`signup.test.ts` covers the taken email."),
            note(4., by("ses_dark", "Dark mode for the settings page"), "The hint reads well in the dark too."),
            note(3., by("ses_wren", "Wren"), "Tonight’s build has it."),
            note(2., by("ses_gone", "Rook"), "Left the old form’s styles for later."),
            note(1., json!({ "source": "github", "name": "octocat" }), "Thanks, this was driving me mad."),
        ] }), None);
    }

    pub fn work_queue_mention_fixture(&self, text: &str, reply: Value) {
        self.state().queue.mention_fixture(text, reply);
    }

    /// What it says `status` counts, whatever its items are.
    pub fn count_status(&self, status: &str, count: usize) {
        self.state().queue.counted.push((status.to_owned(), count));
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// Its Work Queue is an older box's: it places no sub-item under its parent, nor counts lanes.
    pub fn older_queue(&self) {
        self.state().queue.older = true;
    }

    /// A view from before the separate count of open items without a label.
    pub fn queue_before_no_label(&self) {
        self.state().queue.before_no_label = true;
    }

    /// Its Work Queue words its lists and keeps its count (#5622): `empty`, what a list
    /// says when it lists nothing; `badge`, the count until the Work Queue's opened.
    pub fn queue_says(&self, empty: &str, badge: usize) {
        self.state().queue.says = (empty.to_owned(), badge);
    }

    /// What it says an item added with nothing said starts as.
    pub fn new_items_start(&self, status: &str, priority: &str) {
        self.state().queue.starts = Some((status.to_owned(), priority.to_owned()));
    }

    /// The day its Work Queue says it is, whatever the moment it's asked at.
    pub fn box_today(&self, day: &str) {
        self.state().queue.today_said = Some(day.to_owned());
    }

    /// One of its Work Queue's items stands in a status its view doesn't list.
    pub fn unlisted_status(&self) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.queue.add_unlisted_status(now);
    }

    /// Its Work Queue lists a status this app has never heard of, with an item in it.
    pub fn newer_status(&self) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.queue.add_newer_status(now);
    }

    /// Its Work Queue lists a closed status and a label colour this app has never heard of (a
    /// newer box's), with an item in that status.
    pub fn newer_closed_status(&self) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.queue.add_newer_closed(now);
    }

    /// Its Work Queue has `count` more Done items than its sample.
    pub fn many_done(&self, count: usize) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.queue.add_done(count, now);
    }

    /// Its Work Queue has many more labels than a menu shows at once.
    pub fn many_labels(&self) {
        self.state().queue.add_many_labels();
    }

    /// It adds no computers, saying why (a member of a setup, say).
    pub fn cannot_add(&self, why: &str) {
        self.state().areas.add_cannot = Some(why.to_owned());
    }

    /// The setup code it last made (`POST kuvo/computers/add/code`), and when it ends (ms).
    pub fn setup_code_now(&self) -> Option<(String, f64)> {
        self.state().areas.setup_code.clone()
    }

    pub fn desktop_join_state(&self, state: &str) {
        self.state().areas.desktop_join = Some(serde_json::json!({
            "state":state,"name":"Workshop","primary":"Studio","message":"Already in a setup.","number":"583 924"
        }));
    }

    /// An older computer ignores the short code request and returns a bare invitation.
    pub fn legacy_setup_codes(&self, legacy: bool) {
        self.state().areas.legacy_setup_codes = legacy;
    }

    /// It refuses to make a setup code, in its words; `None` makes one again.
    pub fn setup_code_refused(&self, why: Option<&str>) {
        self.state().areas.setup_code_refusal = why.map(str::to_owned);
    }

    /// Its clock moves on by `by` ms (a code it made ends, as the page counts down).
    pub fn advance_clock(&self, by: f64) {
        let mut state = self.state();
        let made = state.made.unwrap_or_else(now_ms);
        state.made = Some(made + by);
    }

    pub fn request_setup_approval(&self, name: &str) {
        let areas = &mut self.state().areas;
        areas.setup_applicant = Some((name.to_owned(), format!("private-ticket-{}", areas.setup_codes)));
    }

    /// Whether that request is still on its way (a code typed just before another is made).
    pub fn request_waits(&self, waits: bool) {
        self.state().areas.setup_request_waits = waits;
    }

    /// Whether it doesn't reach the relay: it makes no setup code, and hears nothing about one.
    pub fn relay_away(&self, away: bool) {
        self.state().areas.relay_away = away;
    }

    /// A server joined with a setup code: it's listed among your computers as `name`.
    pub fn server_joined(&self, name: &str) {
        let mut state = self.state();
        if !state.areas.added.iter().any(|added| added == name) {
            state.areas.added.push(name.to_owned());
        }
        let line = state.area("GET", "kuvo/computers").map(|(_, said)| said.to_string());
        if let Some(line) = line {
            state.computers.retain(|_, sender| sender.send(line.clone()).is_ok());
        }
    }

    /// The setup's update to its accepted release, as its list says it (`fleetUpdate`): the
    /// summary, and each computer's progress by key (one left out reports none, as a Kuvo older
    /// than that). It answers Update Now and Dismiss (`update.fleet`).
    pub fn fleet_update(&self, summary: Value, rows: Vec<(&str, Value)>) {
        let mut state = self.state();
        for (key, row) in &rows {
            let version = Some(row.clone());
            if *key == "key_stand_in" {
                state.running_release = version;
            } else if let Some(peer) = state.peers.get(*key) {
                peer.state().running_release = version;
            }
        }
        state.areas.fleet = Some(summary);
        state.areas.fleet_rows = rows.into_iter().map(|(key, row)| (key.to_owned(), row)).collect();
    }

    /// An update snapshot in the box’s wire format.
    pub fn fleet_sample(&self, failed: bool, finished: bool, _now: f64) {
        let target = "0.8.0-beta.38";
        let current = "0.8.0-beta.35";
        let up = json!({ "current": target, "target": target, "state": "up-to-date", "canRetry": false, "line": { "words": "beta.38 · Up to date", "phase": "done", "tone": "done", "brief": "Up to date" } });
        let ready = json!({ "current": current, "target": target, "state": "ready", "canRetry": false, "line": { "words": "Ready for beta.38", "phase": "ready", "tone": "done", "brief": "Ready" } });
        let off = json!({ "current": current, "target": target, "state": "off", "canRetry": false, "line": { "words": "beta.35 · Can’t be reached: updates when it’s back", "phase": "off", "tone": "off", "brief": "Can’t be reached" } });
        let reason = "There isn’t room to prepare the release.";
        let devbox = if failed {
            json!({ "current": current, "target": target, "state": "cannot", "reason": reason, "fixable": true, "canRetry": true, "line": { "words": format!("beta.35 · {reason}"), "tone": "warning", "short": "Can’t update", "brief": "Can’t update" } })
        } else {
            json!({ "current": current, "target": target, "state": "getting-ready", "canRetry": false, "line": { "words": "Getting beta.38 ready…", "phase": "getting-ready", "tone": "working", "brief": "Getting ready…" } })
        };
        let rows = if finished {
            vec![("key_stand_in", up.clone()), ("key_devbox", up.clone()), ("key_studio", up.clone()), ("key_more_0", up)]
        } else {
            vec![("key_stand_in", up), ("key_devbox", devbox), ("key_studio", off), ("key_more_0", ready)]
        };
        let summary = if finished {
            json!({ "target": target, "stage": "finished", "phase": "done", "done": 4, "updating": 0, "behind": 0, "failed": 0,
                "dismissed": false, "failures": [], "shown": false })
        } else if failed {
            json!({ "target": target, "stage": "failed", "phase": "switching", "done": 2, "updating": 0, "behind": 1, "failed": 1,
                "dismissed": false, "failures": [], "shown": true, "warning": true, "title": "devbox can’t update to beta.38", "detail": format!("devbox: {reason}"), "note": "2 of 4 up to date." })
        } else {
            json!({ "target": target, "stage": "downloading", "phase": "switching", "done": 2, "updating": 1, "behind": 1, "failed": 0,
                "dismissed": false, "failures": [], "shown": true, "warning": false, "title": "Updating to beta.38 · 2 of 3 ready",
                "detail": "Everything works on beta.35 while your computers get ready.", "note": "Everything works on beta.35 while your computers get ready." })
        };
        self.more_computers(1);
        self.fleet_update(summary, rows);
    }

    /// The setup's update at one of its six phases (0 to 5), in the box's wire format: all getting
    /// ready, some ready, all ready, switching, up to date but one off, all up to date.
    pub fn fleet_phase(&self, phase: usize) {
        self.fleet_release(phase, "0.8.0-beta.44", "0.8.0-beta.43");
    }

    pub fn fleet_release(&self, phase: usize, target: &str, current: &str) {
        let row = |step: &str| -> Value {
            let (state, words, brief, tone, phase, fill): (&str, String, String, &str, &str, Option<f64>) = match step {
                "ready" => ("ready", "Ready for beta.44".into(), "Ready".into(), "done", "ready", None),
                "switching" => ("updating", "Switching to beta.44…".into(), "Switching…".into(), "working", "switching", None),
                "done" => ("up-to-date", "beta.44 · Up to date".into(), "Up to date".into(), "done", "done", None),
                "off" => ("off", "beta.43 · seen 2h ago".into(), "beta.43 · seen 2h ago".into(), "off", "off", None),
                filling => {
                    let fill: f64 = filling.parse().unwrap_or(0.);
                    let words = format!("Getting ready · {}%", (fill * 100.).round());
                    ("getting-ready", words.clone(), words, "working", "getting-ready", Some(fill))
                }
            };
            let mut line = json!({ "words": words, "tone": tone, "phase": phase, "brief": brief });
            if let Some(fill) = fill { line["fill"] = json!(fill); }
            let mut row = json!({ "current": if state == "up-to-date" { target } else { current }, "target": target, "state": state, "canRetry": false, "line": line });
            if state == "updating" { row["stage"] = json!("switching"); }
            row
        };
        let (steps, summary_phase, title, detail): ([&str; 4], &str, &str, Option<&str>) = match phase {
            0 => (["0.72", "0.40", "0.15", "0.58"], "getting-ready", "Getting beta.44 ready", Some("Your computers stay on beta.43 meanwhile.")),
            1 => (["ready", "0.81", "ready", "0.64"], "getting-ready", "Getting beta.44 ready · 2 of 4", Some("Your computers stay on beta.43 meanwhile.")),
            2 => (["ready"; 4], "ready", "beta.44 is ready · 4 of 4", Some("They switch next.")),
            3 => (["done", "switching", "ready", "ready"], "switching", "Switching to beta.44 · 1 of 4 done", Some("3 still on beta.43.")),
            4 => (["done", "done", "done", "off"], "waiting", "beta.44 · 3 of 4 up to date", Some("old-mini updates when it’s back.")),
            6 => (["ready", "done", "done", "done"], "switching", "Checking the update", None),
            _ => (["done"; 4], "done", "All 4 on beta.44", None),
        };
        let keys = ["key_stand_in", "key_devbox", "key_studio", "key_old"];
        for (key, name, step) in [("key_studio","studio-mini",steps[2]), ("key_old","old-mini", steps[3])] {
            let peer = self.peer_box(key).unwrap_or_else(|| Self::machine(self.inner.replies, name));
            peer.set_down(step == "off");
            self.add_peer(key, peer);
        }
        let rows = keys.iter().zip(steps).map(|(key, step)| (*key, row(step))).collect();
        let done = steps.iter().filter(|step| **step == "done").count();
        let mut summary = json!({ "target": target, "stage": "downloading", "done": done, "updating": 0, "behind": 0, "failed": 0,
            "dismissed": false, "failures": [], "shown": true, "warning": false, "title": title, "phase": summary_phase });
        if let Some(detail) = detail {
            summary["detail"] = json!(detail);
            summary["note"] = json!(detail);
        }
        self.more_computers(0);
        self.fleet_update(summary, rows);
        if phase == 6 {
            self.state().running_release = Some(json!({
                "current":current, "target":target, "rolledBackTo":current,
                "reason":format!("Kuvo {target} didn’t start. You can keep working.")
            }));
        }
    }

    /// The setup's update waits on old-mini, off, since `since`, shown as waiting, still, from
    /// `still` (as the box says once the rest are up to date: `fleet_phase(4)`).
    pub fn fleet_waiting(&self, since: f64, still: f64) {
        let mut state = self.state();
        if let Some(summary) = state.areas.fleet.as_mut() {
            summary["waiting"] = json!({ "computers": ["old-mini"], "since": since as i64, "still": still as i64 });
        }
    }

    /// What's New as its box has it for this changelog, with `more` (`had`, `behind`, `due`).
    pub fn whats_new(&self, changelog: &str, more: Value) {
        let mut news = news_of(changelog);
        news.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
        self.state().news = Some(news);
    }

    /// Try Again for a computer is refused with `words`, as a box whose release moved on says.
    pub fn retry_refused(&self, words: &str) {
        self.state().areas.retry_refused = Some(words.to_owned());
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It's from before it took the release its app carries itself (no `computers.update.here`).
    pub fn from_before_update_here(&self) {
        self.state().before_update_here = true;
    }

    /// Conversation `session` is the coding agents', with these messages.
    pub fn hold_messages(&self, session: &str, messages: Vec<Value>) {
        let mut worded = messages.clone();
        word_messages(&mut worded);
        let mut state = self.state();
        state.agent_sessions.insert(session.to_owned());
        state.worded = Some((session.to_owned(), worded));
        state.messages.insert(session.to_owned(), messages);
    }

    /// It's a box from before Find looked through a conversation on its computer.
    pub fn before_find(&self) {
        self.state().before_find = true;
    }

    /// A conversation of the coding agents' (Claude Code, Codex…), as its list knows it: read
    /// through the agents' bridge (`kuvo/agents/api/…`).
    pub fn add_agent_session(&self, session: &str) {
        self.state().agent_sessions.insert(session.to_owned());
    }

    /// The release its app carries waits for it (`computers.update.here`): its own row says how
    /// (`waiting`, `updating`, `failed`) with Update Now, asked first while `working` sessions are
    /// at work on it.
    pub fn own_update_waits(&self, state: &'static str, working: usize) {
        self.state().areas.here_update = Some(areas::Updating { state, working });
    }

    pub fn own_update_words(&self, title: String, detail: String) {
        self.state().areas.here_update_words = Some((title, detail));
    }

    pub fn finish_own_update(&self) {
        self.state().areas.here_update = None;
    }

    /// It lists the computer `key` at the SSH destination `id`.
    pub fn lists_at(&self, key: &str, id: &str) {
        self.state().areas.ids.push((key.to_owned(), id.to_owned()));
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It says the older machine `key`, which it didn't set up over SSH, is to be set up over SSH
    /// from here (its row's `update`, and `add`).
    pub fn needs_set_up_over_ssh(&self, key: &str) {
        self.state().areas.to_set_up.push(key.to_owned());
    }

    /// Sets the `system` string reported for computer `key` (or clears it when `None`).
    pub fn set_computer_system(&self, key: &str, system: Option<&str>) {
        let mut state = self.state();
        state.areas.systems.retain(|(existing, _)| existing != key);
        state.areas.systems.push((key.to_owned(), system.map(str::to_owned)));
    }

    /// It's the main computer of a setup with every computer it lists.
    pub fn setup_roles(&self) {
        self.state().areas.roles = Some(areas::Roles { primary: "key_stand_in".into(), epoch: 3 });
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// A machine still joining, listed beside its computers: `state` `starting`, `waiting` or
    /// `trying`, why (`busy` or `failed`), in the box's words.
    pub fn machine_joining(&self, name: &str, state: &str, reason: &str) {
        let row = areas::joining(name, state, reason);
        let mut state = self.state();
        state.areas.joining.retain(|each| each["name"] != json!(name));
        state.areas.joining.push(row);
    }

    /// A machine that was joining is in now: no longer listed as joining.
    pub fn machine_joined(&self, name: &str) {
        self.state().areas.joining.retain(|each| each["name"] != json!(name));
    }

    /// Its list of computers has this computer alone.
    /// Its computer, and devbox's, describe removing Kuvo from them (`kuvo/removal`, #5111): the
    /// sample `sheet` for this one (`areas::removal_sheet`), devbox's its own.
    pub fn removes_kuvo(&self, here: Value, devbox: Value) {
        let mut state = self.state();
        state.removal = Some(here);
        state.areas.removes_kuvo = true;
        if let Some(peer) = state.peers.get("key_devbox") {
            peer.state().removal = Some(devbox);
        }
    }

    /// The removal asked of its computer, as the app sent it (none: none was).
    pub fn removal_asked(&self) -> Option<Value> {
        self.state().removal_asked.clone()
    }

    pub fn computers_alone(&self) {
        self.state().areas.computers_alone = true;
    }

    /// This computer's Kuvo updated to `version` (its box started again on it).
    pub fn here_kuvo(&self, version: &str) {
        self.state().areas.here_kuvo = Some(version.to_owned());
    }


    /// The setup's account (#5112), as the box holds it.
    pub fn cloud(&self, cloud: cloud::Cloud) {
        self.state().areas.cloud = Some(cloud);
    }

    /// The setup's account as it is now (what a test asked of it).
    pub fn cloud_now(&self) -> Option<cloud::Cloud> {
        self.state().areas.cloud.clone()
    }

    /// The sandbox `name` joined: it's ready, listed under the key it joined as.
    pub fn sandbox_joins(&self, name: &str) {
        if let Some(sandbox) = self.state().areas.cloud.as_mut().and_then(|cloud| cloud.sandboxes.iter_mut().find(|sandbox| sandbox.name == name)) {
            sandbox.state = "ready";
            sandbox.key = Some(format!("key_sb_{name}"));
        }
    }

    /// Signed in from another of your computers.
    pub fn signed_in_elsewhere(&self) {
        if let Some(cloud) = self.state().areas.cloud.as_mut() {
            cloud.signed_in = true;
        }
    }

    /// Every checkout reads as `state` from now on (`pending`, `paid`, `declined`…).
    pub fn checkout_becomes(&self, state: &'static str) {
        if let Some(cloud) = self.state().areas.cloud.as_mut() {
            cloud.checkout = state;
        }
    }

    /// The setup's one update, as the box says it with your computers.
    pub fn setup_update(&self, update: Value) {
        self.state().areas.setup_update = Some(update);
    }

    /// What the box says of a computer's row, by key: `fields` over the sample's.
    pub fn row_says(&self, key: &str, fields: Value) {
        self.state().areas.row_says.push((key.to_owned(), fields));
    }

    /// `more` machines listed after the sample's (a long list).
    pub fn more_computers(&self, more: usize) {
        self.state().areas.more_computers = more;
    }

    /// What renaming and removing say (`503`) instead of doing it, as a box that can't ask the
    /// computer that writes the record says it.
    pub fn manage_refused(&self, words: &str) {
        self.state().areas.manage_refused = Some(words.to_owned());
    }

    /// It isn't a Mac's own box shown in the menu bar (a machine's, or one on Linux): the first
    /// Quit has nothing to note.
    pub fn not_in_menu_bar(&self) {
        self.state().areas.no_menu_bar = true;
    }

    /// The old Kuvo Code app is open on this Mac: removing a machine waits, saying so.
    pub fn old_app_open(&self) {
        self.state().areas.old_app = true;
    }

    /// Whether its list of computers can be read (else 503, as a box that isn't answering).
    pub fn computers_readable(&self, readable: bool) {
        self.state().areas.computers_down = !readable;
    }

    /// Every sign-in under way ends so (the box's words for a failure: `message`, the engine's).
    pub fn end_sign_ins(&self, ending: settings::Ending, message: Option<&str>) {
        self.state().settings.end_sign_ins(ending, message);
    }

    /// From now on, agents' pages return to this port on 127.0.0.1, for a client elsewhere to
    /// forward (`sign-in.forward`).
    pub fn set_sign_in_return_port(&self, port: u16) {
        self.state().settings.return_port = Some(port);
    }

    /// From now on, every page return is turned down, as by a sign-in that's gone there.
    pub fn refuse_sign_in_returns(&self) {
        self.state().settings.refuse_returns = true;
    }

    pub fn defer_pasted_codes(&self) {
        self.state().settings.defer_pasted_codes = true;
    }

    /// From now on, sign-ins under way say this device code.
    pub fn set_user_code(&self, code: &str) {
        self.state().settings.set_user_code(code);
    }

    /// A value in this computer's settings changes, as on its computer meanwhile.
    pub fn set_config_value(&self, path: &[&str], value: Value) {
        self.state().settings.set_config(path, value);
    }

    /// From now on it stands in for a box on another computer (a machine's), or this one's again.
    pub fn set_elsewhere(&self, elsewhere: bool) {
        self.state().elsewhere = elsewhere;
    }

    /// The computer's name as reported by the stand-in.
    pub fn set_computer_name(&self, name: &str) {
        self.state().name = Some(name.to_owned());
    }

    /// The Library's sample: draft A's five bots, here, and what they handed over across two
    /// computers; `empty`: nothing handed over yet, on one computer.
    pub fn library_sample(&self, empty: bool) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.library.empty = empty;
        state.bots.bots.clear();
        state.bots.elsewhere.clear();
        state.bots.held.clear();
        for (id, name, color, shape) in library::BOTS {
            state.bots.add(id, name, json!({ "color": color, "shape": shape, "face": "calm" }), now);
        }
        state.sync_bots();
    }

    /// The files were deleted, with no copy kept.
    pub fn library_deleted(&self, ids: &[&str]) {
        let mut state = self.state();
        state.library.deleted = ids.iter().map(|id| (*id).to_owned()).collect();
        let now = state.made.unwrap_or_else(now_ms);
        state.library.tell(now);
    }

    /// From now on the Library says item `id` was handed over in `session`, at `message`.
    pub fn library_handed_in(&self, id: &str, session: &str, message: &str) {
        let mut state = self.state();
        state.library.handed_in.insert(id.to_owned(), (session.to_owned(), message.to_owned()));
        let now = state.made.unwrap_or_else(now_ms);
        state.library.tell(now);
    }

    /// From now on the Library says `name`'s first copy is still arriving (or, with `None`, not).
    pub fn library_receiving(&self, name: Option<&str>) {
        let mut state = self.state();
        state.library.receiving = name.map(str::to_owned);
        let now = state.made.unwrap_or_else(now_ms);
        state.library.tell(now);
    }

    /// The Marketplace's sample: nothing added yet, or a setup in use (a second computer too).
    pub fn marketplace_sample(&self, sample: marketplace::Sample) {
        self.state().marketplace.sample(sample);
    }

    /// From now on, skill `id` knows a newer version: its row offers Update, and its details
    /// carry the changed files and SKILL.md's diff under `available`.
    pub fn marketplace_skill_update(&self, id: &str) {
        self.state().marketplace.skill_update(id);
    }

    /// The same ready-made bot the disposable box serves in conformance tests.
    pub fn catalog_bot() -> Value {
        serde_json::from_str(include_str!("../../../box/test/fixtures/marketplace/agent.json")).expect("catalog fixture")
    }

    pub fn catalog_readable(&self, readable: bool) {
        self.state().catalog_unavailable = !readable;
    }

    /// A computer from before one field took any text: no `look`, no `page`.
    pub fn marketplace_older(&self, older: bool) {
        self.state().marketplace.older = older;
    }

    /// Adding this skill fails, as one GitHub doesn't answer for does (none: every one is added).
    pub fn marketplace_look_fails_on(&self, skill: Option<&str>) {
        self.state().marketplace.look_fails_on = skill.map(str::to_owned);
    }

    /// Import skills: its scan of this computer's agents fails, or finds no skills.
    pub fn marketplace_import_fails(&self, fails: bool) {
        self.state().marketplace.import_fails = fails;
    }

    pub fn marketplace_import_empty(&self, empty: bool) {
        self.state().marketplace.import_empty = empty;
    }

    /// Importing copies the picks before `skill` (in the box's order), then fails on `skill`.
    pub fn marketplace_import_fail_on(&self, skill: Option<&str>) {
        self.state().marketplace.import_fail_on = skill.map(str::to_owned);
    }

    /// An integration's entry in Kuvo's list changes, while someone may be looking at it.
    pub fn marketplace_app_changes(&self, id: &str, field: &str, value: Value) {
        self.state().marketplace.app_changes(id, field, value);
    }

    pub fn catalog_bots(&self, bots: Vec<Value>) {
        self.state().marketplace.catalog["agents"] = Value::Array(bots);
    }

    /// The Marketplace as a box that keeps each computer's sign-in (#5457) answers it, over these
    /// computers (after the sample is chosen).
    pub fn marketplace_fleet(&self, layout: marketplace::Layout) {
        self.state().marketplace.fleet(layout);
    }

    /// Whether the Marketplace's list is confirmed with the main computer, as the box says it
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// (`confirmed`, `checking`, `unanswered`); none as an older box, which doesn't say.
    pub fn marketplace_list_state(&self, state: Option<&'static str>) {
        self.state().marketplace.list_state = state;
    }

    /// Cloudflare is among the integrations: your own link, named as the server names itself.
    pub fn marketplace_cloudflare(&self) {
        self.state().marketplace.add_cloudflare();
    }

    /// The sign-in of `app` finished on `computer`, as its browser page would end.
    pub fn marketplace_sign_in_done(&self, app: &str, computer: &str) {
        self.state().marketplace.sign_in_done(app, computer);
    }

    /// The service refused the sign-in of `app` on `computer`.
    pub fn marketplace_sign_in_refused(&self, app: &str, computer: &str) {
        self.state().marketplace.sign_in_refused(app, computer);
    }

    /// `computer` is away, or back.
    pub fn marketplace_computer_away(&self, computer: &str, away: bool) {
        self.state().marketplace.computer_away(computer, away);
    }

    /// `computer` is still waiting for `app` to reach it, or has it now.
    pub fn marketplace_waiting_for_integration(&self, app: &str, computer: &str, waiting: bool) {
        self.state().marketplace.waiting_for_integration(app, computer, waiting);
    }

    /// `computer` is still waiting for `app`'s key to reach its Vault, or has it now.
    pub fn marketplace_waiting_for_key(&self, app: &str, computer: &str, waiting: bool) {
        self.state().marketplace.waiting_for_key(app, computer, waiting);
    }

    /// A token sent to `computer` from the sheet isn't kept there, for this reason.
    pub fn marketplace_token_fails(&self, computer: &str, words: &str) {
        self.state().marketplace.token_fails(computer, Some(words));
    }

    /// The service refuses a token's check (422), or can't be reached (502), with these words;
    /// `None`: it takes it.
    pub fn marketplace_token_check(&self, answer: Option<(u16, &str)>) {
        self.state().marketplace.token_check(answer);
    }

    /// `computer` keeps a token sent from the sheet again.
    pub fn marketplace_token_kept(&self, computer: &str) {
        self.state().marketplace.token_fails(computer, None);
    }

    /// Each `(computer, token)` the sheet sent so far.
    pub fn marketplace_tokens_sent(&self) -> Vec<(String, String)> {
        self.state().marketplace.tokens_sent()
    }

    /// For a shot: a sign-in walk's pages end by themselves, as `script` says.
    pub fn marketplace_walk_script(&self, script: marketplace::Script) {
        self.state().marketplace.walk_script(script);
    }

    /// Integrations across four computers (#5571): mcp.cloudflare.com signed in on This Mac alone,
    /// and with `many`, 20 more, most signed in everywhere and a few on some (Notion refused on
    /// hetzner).
    pub fn marketplace_many_integrations(&self, many: bool) {
        self.state().marketplace.many_integrations(many);
    }

    /// The Marketplace advertises Add Integration in these words: its button, the sheet's title,
    /// the field's and the sheet's button.
    pub fn marketplace_add_words(&self, words: [&str; 4]) {
        self.state().marketplace.add_words = Some(words.map(str::to_owned));
    }

    /// The Marketplace says its filtered line in these words.
    pub fn marketplace_filtered_words(&self, words: &str) {
        self.state().marketplace.filtered_words = Some(words.to_owned());
    }

    /// Add Integration refuses a pasted key under both usual headers, until a header name is given.
    pub fn marketplace_key_refused(&self, refused: bool) {
        self.state().marketplace.key_refused = refused;
    }

    /// An agent's card answered on this computer, or another window, turns `app` off or on for
    /// `computer`: those following it are told, as the box tells them.
    pub fn marketplace_turn_here(&self, app: &str, computer: &str, on: bool) {
        let mut state = self.state();
        let name = state.name();
        state.marketplace.turned(app, on, &json!({ "computer": computer }), &name);
    }

    /// Another computer turns `app` off or on there.
    pub fn marketplace_turn(&self, app: &str, computer: &str, on: bool) {
        self.state().marketplace.turn(app, computer, on);
    }

    /// The same of a server in `computer`'s own settings.
    pub fn marketplace_turn_command(&self, computer: &str, server: &str, on: bool) {
        self.state().marketplace.turn_command(computer, server, on);
    }

    /// `computer` is on a Kuvo from before Turn Off.
    pub fn marketplace_cant_switch(&self, computer: &str) {
        self.state().marketplace.cant_switch(computer);
    }

    /// A computer doesn't answer as something is turned off or on there.
    pub fn marketplace_turn_fails(&self, fails: bool) {
        self.state().marketplace.turn_fails = fails;
    }

    /// Add Integration saves the integration and its key, but fails to turn it on here.
    pub fn marketplace_enable_fails(&self, fails: bool) {
        self.state().marketplace.enable_fails = fails;
    }

    /// From now on, Insights answers with `sample` (a month of work, a first week, nothing, or a failure).
    pub fn set_insights(&self, sample: insights::Sample) {
        self.state().areas.insights = Some(sample);
    }

    pub fn set_first_ring(&self, key: &str) {
        self.state().areas.first_ring = Some(key.to_owned());
    }

    pub fn set_usage_sample(&self, sample: areas::UsageSample) {
        let mut state = self.state();
        state.areas.usage = sample;
        if sample == areas::UsageSample::CardsRingLow {
            state.areas.ring_pins.insert("antigravity".into(), "antigravity#lab-30".into());
        }
    }

    /// Its cards say every moment whole from now on, as `time`, until `changes_at` (ms since 1970).
    pub fn set_usage_words(&self, time: &str, changes_at: f64) {
        self.state().areas.usage_words = Some((time.to_owned(), changes_at));
    }

    /// Pins wait for the main computer (`limits/ring-pin` answers 202) until `take_ring_pin`.
    pub fn hold_ring_pins(&self) {
        self.state().areas.ring_pin_held = true;
    }

    /// The main computer takes the pin that waited longest: the limits and its receipt say it, and
    /// followers hear it.
    pub fn take_ring_pin(&self) {
        let mut state = self.state();
        state.areas.ring_pin_held = false;
        if !state.areas.ring_pins_waiting.is_empty() {
            let (operation, agent, row) = state.areas.ring_pins_waiting.remove(0);
            let receipt = json!({ "operation": operation, "status": "committed", "revision": "revision", "choices": [] });
            state.areas.ring_pin_receipts.insert(operation, receipt);
            match row {
                Some(row) => state.areas.ring_pins.insert(agent, row),
                None => state.areas.ring_pins.remove(&agent),
            };
            state.areas.ring_pins_version += 1;
        }
        state.usage_followers.retain(|_, sender| sender.send("{}".into()).is_ok());
    }

    /// The main computer refuses the pin that waited longest. Only its receipt says so: the pins
    /// didn't change, so followers hear nothing.
    pub fn refuse_ring_pin(&self, message: &str) {
        let mut state = self.state();
        let (operation, _, _) = state.areas.ring_pins_waiting.remove(0);
        let receipt = json!({ "operation": operation, "status": "interrupted", "message": message });
        state.areas.ring_pin_receipts.insert(operation, receipt);
    }

    /// The next pin is kept as asked, but the connection closes before its answer.
    pub fn lose_ring_pin_answer(&self) {
        self.state().areas.ring_pin_answer_lost = true;
    }

    /// The receipts of the pins that waited are gone.
    pub fn forget_ring_pin_receipts(&self) {
        self.state().areas.ring_pin_receipts.clear();
    }

    /// Another client changes the pins (`ringPinsVersion` moves on): a pin based on the old ones is
    /// refused (409) until the limits are read again.
    pub fn change_ring_pins_elsewhere(&self) {
        self.state().areas.ring_pins_version += 1;
    }

    /// The rings' readings hold until `at` (`meter.freshUntil`, Unix ms).
    pub fn set_meters_fresh_until(&self, at: f64) {
        self.state().areas.meters_fresh_until = Some(at);
    }

    /// A box before the rings' `meter` and pins: the app draws each ring from `rows[].rings`.
    pub fn set_before_meters(&self) {
        self.state().areas.before_meters = true;
    }

    /// A box before a card's rows and foot came whole: the app words them as it did.
    pub fn set_before_rows(&self) {
        self.state().areas.before_rows = true;
    }

    /// The accounts pinned to their agents' rings, by agent.
    pub fn ring_pins(&self) -> std::collections::BTreeMap<String, String> {
        self.state().areas.ring_pins.clone()
    }

    /// How many times a card's ↻ refreshed the limits (`limits/refresh`).
    pub fn usage_refreshes(&self) -> u32 {
        self.state().areas.usage_refreshes
    }

    /// How many times the app asked for a read on attention (`limits/attention`), answered or not.
    pub fn usage_attentions(&self) -> u32 {
        self.state().areas.usage_attentions
    }

    /// Whether this box has `limits/attention` (an older one answers 404).
    pub fn set_attention_route(&self, has: bool) {
        self.state().areas.attention_route = has;
    }

    /// A computer from before backups to another computer were retired, still saying its backup row (none: one
    /// from after, which says nothing of backups). The app never draws it.
    pub fn set_backup_sample(&self, sample: Option<areas::BackupSample>) {
        self.state().areas.backup = sample;
    }

    /// A ↻ the box is still reading after it answered (`refreshPending`), as Antigravity opened
    /// just to read it is, until `complete_usage_refresh`.
    pub fn delay_usage_refresh(&self) {
        self.state().areas.usage_refresh_delayed = true;
    }

    pub fn complete_usage_refresh(&self, sample: areas::UsageSample) {
        let mut state = self.state();
        state.areas.usage_refresh_pending = false;
        state.areas.usage_refresh_delayed = false;
        state.areas.usage_refresh_completed = true;
        state.areas.usage = sample;
        state.usage_followers.retain(|_, sender| sender.send("{}".into()).is_ok());
    }

    /// What its box says of an account from now on (`state`, `line`, `actions`), whatever the
    /// account is: for a client drawing what a box says, a newer box's words among them.
    pub fn set_account_said(&self, account: &str, said: Value) {
        self.state().settings.set_account_said(account, said);
    }

    pub fn fail_next_agent_install(&self, message: &str) {
        self.state().settings.install_failure = Some(message.to_owned());
    }

    /// From now on an install goes on until `end_agent_install`.
    pub fn hold_agent_installs(&self) {
        self.state().settings.hold_installs = true;
    }

    /// An install under way ends: installed, or not and why.
    pub fn end_agent_install(&self, id: &str, failed: Option<&str>) {
        self.state().settings.end_install(id, failed.map(|why| json!({ "state": "failed", "message": why })));
    }

    pub fn set_agent_metadata(&self, id: &str, metadata: Value) {
        self.state().settings.set_agent_metadata(id, metadata);
    }

    /// Whether its bots can be read (`kuvo/bots` answers `503` while not).
    /// Whether `computer`'s first copy of its bots is still coming to this box (`pendingComputers`):
    /// its bots aren't listed meanwhile.
    pub fn bots_pending_from(&self, computer: &str, pending: bool) {
        let mut state = self.state();
        state.bots.pending.retain(|each| each != computer);
        if pending {
            state.bots.pending.push(computer.to_owned());
        }
    }

    /// The Work Queue as a bot's page reads it (`Null`: the read failed); none, an empty list.
    pub fn bot_page_queue(&self, read: Option<Value>) {
        self.state().bots.page_queue = read;
    }

    /// COMPAT(2027-06-22): it lists a bot's work whole on its page, as a box from before.
    pub fn lists_bot_work_whole(&self) {
        self.state().bots.lists_work_whole = true;
    }

    /// COMPAT(2027-06-25): a bot's page says which bots it takes work from, as before 0.8.0-beta.104.
    pub fn says_who_hands_bots_work(&self) {
        self.state().bots.says_who_hands_work = true;
    }

    /// What a bot can be set to (its models, personalities and looks) can't be read, or can again.
    pub fn bot_offers_fail(&self, fail: bool) {
        self.state().bots.offers_fail = fail;
    }

    /// Its box is from before a bot's material could be picked.
    pub fn forget_materials(&self) {
        self.state().bots.no_materials = true;
    }

    /// Its bots are made of each material in turn, wherever it tells of one (the app's pictures).
    pub fn mix_materials(&self) {
        self.state().bots.mixed_materials = true;
    }

    /// One of its bots is black or white, and made of `material` (the app's pictures).
    pub fn paint(&self, id: &str, color: &str, material: Option<&str>) {
        for bot in self.state().bots.bots.iter_mut().filter(|bot| bot["id"] == id) {
            bot["look"]["color"] = "graphite".into();
            bot["look"]["paint"] = color.into();
            if let Some(material) = material {
                bot["look"]["material"] = material.into();
            }
        }
    }

    pub fn bots_readable(&self, readable: bool) {
        let mut state = self.state();
        state.bots.down = !readable;
        if !readable {
            state.bots_followers.clear();
        }
    }

    /// Whether it can say what it holds for other computers (`held` and `refused` are left out of
    /// `kuvo/bots` while it can't check its seals).
    pub fn bots_held_sayable(&self, sayable: bool) {
        self.state().bots.unsealed = !sayable;
    }

    /// Chief, made as a fresh setup makes it, first among its bots: its greeting there, with
    /// (`signed_in`) or without a coding agent signed in.
    pub fn with_chief(&self, signed_in: bool) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.bots.add_chief(now, signed_in);
        state.sync_bots();
    }

    /// No Chief yet: the box says it's still being made (`with_chief` makes it).
    pub fn chief_coming(&self) {
        self.state().bots.primary_coming = true;
    }

    /// Chief as the box keeps it, changed (a sign-in, a free model); those following hear it. What
    /// waited for something to answer him goes, in order, as soon as something does.
    pub fn set_chief(&self, change: impl FnOnce(&mut bots::Primary)) {
        let mut state = self.state();
        if let Some(primary) = state.bots.primary.as_mut() {
            change(primary);
        }
        if state.chief_waits(bots::CHIEF).is_none() {
            let now = now_ms();
            for item in state.queues.remove(bots::CHIEF).unwrap_or_default() {
                let message = user(item["id"].as_str().unwrap_or_default(), now, item["words"].as_str().unwrap_or_default());
                state.messages.entry(bots::CHIEF.into()).or_default().push(message);
            }
        }
        state.told(bots::CHIEF, Followed::Queue);
        state.sync_bots();
    }

    /// Chief as the box keeps it now.
    pub fn chief(&self) -> Option<bots::Primary> {
        self.state().bots.primary.clone()
    }

    /// Its bots and what's pinned of them, changed as another computer would.
    pub fn change_bots(&self, change: impl FnOnce(&mut bots::Bots)) {
        change(&mut self.state().bots);
    }

    /// The changes to the pins, as they came ("PUT bot_mira -").
    pub fn pin_changes(&self) -> Vec<String> {
        self.state().bots.pin_changes.clone()
    }

    /// A bot's job, as it was changed at `at` (ms), by nobody it knows.
    pub fn set_bot_job(&self, bot: &str, details: &str, at: f64) {
        self.bot_changes_job(None, bot, details, at);
    }

    /// The same, by the bot named `by`.
    pub fn bot_changes_job(&self, by: Option<&str>, bot: &str, details: &str, at: f64) {
        let mut state = self.state();
        match by {
            Some(by) => state.bots.job_by.insert(bot.to_owned(), by.to_owned()),
            None => state.bots.job_by.remove(bot),
        };
        if let Some(row) = state.bots.bots.iter_mut().find(|each| each["id"] == json!(bot)) {
            row["jobDetails"] = json!(details);
            state.bots.job_changed.insert(bot.to_owned(), at);
        }
        state.sync_bots();
    }

    /// Whether a bot can be made or changed (`503` while not, as with its engine stopped).
    pub fn bots_changeable(&self, changeable: bool) {
        self.state().bots.stopped = !changeable;
    }

    /// `bot` moves to `computer`: it no longer lists here, and a change to it is held for there.
    pub fn move_bot(&self, bot: &str, computer: &str) {
        let mut state = self.state();
        state.bots.move_away(bot, computer);
        state.sync_bots();
    }

    /// The computer `bot` lives on (one of your others) as the box says it on the bot's row: away,
    /// last heard from at `seen` (ms), or answering (`None`). Those following the bots hear it.
    pub fn bot_computer_away(&self, bot: &str, seen: Option<f64>) {
        let mut state = self.state();
        if let Some(row) = state.bots.elsewhere.iter_mut().find(|each| each["id"] == json!(bot))
            && let Some(row) = row.as_object_mut()
        {
            match seen {
                Some(seen) => {
                    row.insert("away".into(), json!(true));
                    row.insert("lastSeen".into(), json!(seen));
                }
                None => {
                    row.remove("away");
                    row.remove("lastSeen");
                }
            }
        }
        state.sync_bots();
    }

    /// `bot`, on another computer, has `session` as its conversation there.
    pub fn set_elsewhere_session(&self, bot: &str, session: &str) {
        let mut state = self.state();
        if let Some(row) = state.bots.elsewhere.iter_mut().find(|each| each["id"] == json!(bot)) {
            row["session"] = json!(session);
        }
        state.sync_bots();
    }

    /// This box carried `session` from the computer `key` once (its newest page, kept as it keeps
    /// it), as though it was read here before that computer went away.
    pub fn carry(&self, key: &str, session: &str) {
        let _ = Transport::send(self, &Request::get(format!("kuvo/peer-session/{key}/{session}/messages?limit=100&order=desc")));
    }

    /// The computer `bot` lives on switches to a new release (`true`): not away, said to be updating.
    pub fn bot_computer_updating(&self, bot: &str, updating: bool) {
        let mut state = self.state();
        if let Some(row) = state.bots.elsewhere.iter_mut().find(|each| each["id"] == json!(bot))
            && let Some(row) = row.as_object_mut()
        {
            if updating {
                row.remove("away");
                row.remove("lastSeen");
                row.insert("updating".into(), json!(true));
            } else {
                row.remove("updating");
            }
        }
        state.sync_bots();
    }

    /// What `computer` refused of an edit held for `bot`, in its words.
    pub fn refuse_bot_edit(&self, bot: &str, computer: &str, message: &str) {
        let mut state = self.state();
        let at = state.made.unwrap_or_else(now_ms);
        state.bots.refuse(bot, computer, message, at);
    }

    /// The computer `bot` lives on took the edit held for it: the box no longer holds it. (What it
    /// took is that computer's to show.)
    pub fn take_held_bot_edit(&self, bot: &str) {
        let mut state = self.state();
        state.bots.held.retain(|held| held["bot"] != json!(bot));
    }

    /// `bot`, here or on another computer, is one whose making never finished: listed only to be
    /// deleted (`unfinished`).
    pub fn set_bot_unfinished(&self, bot: &str) {
        let mut state = self.state();
        let bots = &mut state.bots;
        for row in bots.bots.iter_mut().chain(bots.elsewhere.iter_mut()).filter(|row| row["id"] == json!(bot)) {
            row["unfinished"] = json!(true);
        }
        state.sync_bots();
    }

    /// One more bot here, idle, in `look`.
    pub fn add_bot(&self, id: &str, name: &str, look: Value) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        state.bots.add(id, name, look, now);
        state.sync_bots();
    }

    /// What the box says `bot`'s model and effort are, in its words (`modelWords`).
    pub fn set_bot_model_words(&self, bot: &str, words: &str) {
        let mut state = self.state();
        if let Some(row) = state.bots.bots.iter_mut().find(|row| row["id"] == json!(bot)) {
            row["modelWords"] = json!(words);
        }
        state.sync_bots();
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// Lists its bots as a box from before their words does.
    pub fn bots_unworded(&self) {
        self.state().bots_unworded = true;
    }

    /// A plain preview on the next list, here or on another computer.
    pub fn set_bot_reply(&self, bot: &str, words: &str) {
        let mut state = self.state();
        state.bots.last_replies.insert(bot.to_owned(), words.to_owned());
        state.sync_bots();
    }

    /// What `bot` is doing now, as its box says it (`bots.now`): those following the bots hear it.
    pub fn set_bot_now(&self, bot: &str, now: Value) {
        let mut state = self.state();
        let mut now = now;
        // (Since when, where the test doesn't say: as it opens; and none at work or asking.)
        if now.get("since").is_none() {
            now["since"] = json!(state.made.unwrap_or_else(now_ms));
        }
        for count in ["working", "asking"] {
            if now.get(count).is_none() {
                now[count] = json!(0);
            }
        }
        // Its own, or one on another computer as that computer told this box.
        let bots = &mut state.bots;
        if let Some(listed) = bots.bots.iter_mut().chain(bots.elsewhere.iter_mut()).find(|each| each["id"] == json!(bot)) {
            listed["now"] = now;
        }
        state.sync_bots();
    }

    /// A conversation's own wake-ups and watches (one that isn't a bot's: its list row says none).
    pub fn set_session_wakes(&self, session: &str, wakes: Vec<Value>, watches: Vec<Value>) {
        let mut state = self.state();
        state.wakes.insert(session.to_owned(), json!({ "wakes": wakes, "watches": watches, "paused": false }));
        state.told(session, Followed::Wakes);
    }

    /// A bot's schedule, as its computer says it on both routes.
    pub fn set_bot_wakes(&self, bot: &str, wakes: Vec<Value>, watches: Vec<Value>) {
        let mut state = self.state();
        let made = state.made.unwrap_or_else(now_ms);
        let set_next = |row: &mut Value| {
            if let Some(wake) = wakes.first() {
                row["wakes"] = wake["due"].clone();
            } else {
                row.as_object_mut().expect("bot row").remove("wakes");
            }
        };
        // One on another computer: its row carries what that computer told this box of them.
        if let Some(there) = state.bots.elsewhere.iter_mut().find(|each| each["id"] == bot) {
            // (As the box words it: with what it's doing there, idle unless told otherwise.)
            if there.get("now").is_none_or(Value::is_null) {
                there["now"] = json!({ "working": 0, "asking": 0, "state": "idle", "since": made });
            }
            set_next(there);
            state.sync_bots();
            return;
        }
        let Some(listed) = state.bots.bots.iter_mut().find(|each| each["id"] == bot) else { return };
        let session = listed["session"].as_str().expect("bot session").to_owned();
        set_next(listed);
        listed["watching"] = json!(watches.len());
        state.wakes.insert(session.clone(), json!({ "wakes": wakes, "watches": watches, "paused": false }));
        state.sync_bots();
        state.told(&session, Followed::Wakes);
    }

    /// A bot's sessions on `kuvo/work?bot=`, overriding the sample list for `bot`.
    pub fn set_bot_work(&self, bot: &str, sessions: Vec<Value>) {
        let mut state = self.state();
        state.bots.set_work(bot, sessions);
        state.background_changed();
    }

    /// `bot`'s computer no longer lists it (deleted there, or that computer was removed).
    pub fn forget_bot_elsewhere(&self, bot: &str) {
        self.state().bots.elsewhere.retain(|each| each["id"] != json!(bot));
    }

    pub fn enable_output_kind_filter(&self) {
        self.state().output_kind_filter = true;
    }

    pub fn add_output(&self, session: &str, mut artifact: Value, bytes: &[u8]) {
        let mut state = self.state();
        // (What a test leaves out, as the box lists an output of its own.)
        let computer = json!({ "id": "key_stand_in", "name": state.name(), "here": true });
        let given = [("artifactId", artifact["id"].clone()), ("away", json!(false)), ("computer", computer), ("gone", Value::Null), ("pinned", json!(false)), ("updated", Value::Null)];
        for (name, value) in given {
            if artifact.get(name).is_none() {
                artifact[name] = value;
            }
        }
        if artifact.get("shelf").is_none() {
            artifact["shelf"] = json!(match artifact["kind"].as_str() {
                Some("image") => "images",
                Some("code") => "code",
                Some("download") => "data",
                _ => "docs",
            });
        }
        if artifact["latest"].get("hash").is_none() {
            artifact["latest"]["hash"] = Value::Null;
        }
        let id = artifact["id"].as_str().expect("artifact id");
        let version = artifact["latest"]["n"].as_u64().expect("artifact version");
        state.output_bytes.insert(format!("kuvo/artifacts/{id}/versions/{version}"), bytes.to_vec());
        state.outputs.entry(session.to_owned()).or_default().push(artifact);
        state.told(session, Followed::Outputs);
        state.told(session, Followed::OutputPictures);
    }

    /// From now on `session`'s outputs say how each computer answered (`computers`, as a box words
    /// it: one that didn't answer with its `message`).
    pub fn set_output_computers(&self, session: &str, computers: Value) {
        let mut state = self.state();
        state.output_computers.insert(session.to_owned(), computers);
        state.told(session, Followed::Outputs);
        state.told(session, Followed::OutputPictures);
    }

    /// Sign-ins under way are forgotten, as by an engine that started over.
    pub fn forget_sign_ins(&self) {
        self.state().settings.forget_sign_ins();
    }

    /// Whether the coding agents' bridge runs: while not, they're down, as a box says when nothing
    /// started them for two minutes, with Try Again (PROTOCOL.md, "The coding agents' state").
    pub fn agents_running(&self, running: bool) {
        self.state().settings.agents_away = (!running).then(|| json!({ "message": "The coding agents haven't started.", "reason": "agentsDown", "action": { "label": "Try Again", "route": "kuvo/agents/start" } }));
    }

    /// The anonymous usage note not shown yet: on, but nothing sent (`why: notShown`).
    pub fn analytics_unnoted(&self) {
        self.state().settings.analytics_unnoted = true;
    }

    /// The main computer hasn't said yet how the usage switch stands (`why: waiting`), or has.
    pub fn analytics_waiting(&self, waiting: bool) {
        self.state().settings.analytics_waiting = waiting;
    }

    /// The engine still reading its providers (`providersReading`), or done (`false`).
    pub fn providers_reading(&self, reading: bool) {
        self.state().settings.providers_reading = reading.then(|| json!({ "message": "Reading OpenCode’s providers. This may take a few seconds.", "reason": "providersReading" }));
    }

    /// What agents need is said on the way (`sign-in.waits`), and what you use on your other
    /// computers: each one's id, and whether it's a coding agent's. None: not known yet.
    pub fn used_elsewhere(&self, used: Option<&[(&str, bool)]>) {
        let rows = |used: &[(&str, bool)]| used.iter().map(|(id, agent)| json!({ "id": id, "side": if *agent { "agents" } else { "engine" } })).collect::<Vec<_>>();
        self.state().settings.used_elsewhere = Some(used.map(|used| json!(rows(used))));
        // (They come with your other computers' accounts, which Accounts shows.)
        if self.accounts_followed() && let Some(page) = self.every_account() {
            self.state().accounts_followers.retain(|_, follower| follower.send(page.to_string()).is_ok());
        }
    }

    /// Whether Accounts is followed on it now.
    pub fn accounts_followed(&self) -> bool {
        !self.state().accounts_followers.is_empty()
    }

    pub fn providers_failed(&self, message: &str) {
        self.state().settings.providers_reading = Some(json!({ "message": message }));
    }

    /// The coding agents' bridge restarting (a newer build taking over), as a box says it after
    /// waiting half a minute for it.
    pub fn agents_restarting(&self) {
        self.state().settings.agents_away = Some(json!({ "message": "The coding agents are restarting. This takes a few seconds.", "reason": "agentsRestarting" }));
    }

    /// The coding agents' bridge down, in the box's `words`, with Try Again where `try_again`.
    pub fn agents_down(&self, words: &str, try_again: bool) {
        let mut away = json!({ "message": words, "reason": "agentsDown" });
        if try_again {
            away["action"] = json!({ "label": "Try Again", "route": "kuvo/agents/start" });
        }
        self.state().settings.agents_away = Some(away);
    }

    /// Whether Try Again (`kuvo/agents/start`) gets the coding agents running.
    pub fn agents_start_works(&self, works: bool) {
        self.state().settings.agents_start = works;
    }

    /// It answers as a box newer than today's, and so do its other computers' boxes: words and
    /// fields this app doesn't know yet, so their answers aren't held to today's routes
    /// (`contract`). Before the app opens what it follows: a follow keeps how it was opened.
    pub fn newer_than_today(&self) {
        let peers: Vec<StandIn> = {
            let mut state = self.state();
            state.newer = true;
            state.peers.values().cloned().collect()
        };
        for peer in peers {
            peer.newer_than_today();
        }
    }

    /// From now on, a stand-in's drift from the box's routes is said and kept, never stops the run
    /// at once: for shots, whose screens are set up as no test does; they fail once drawn, naming
    /// each screen that drifted (`drift_since`).
    pub fn drift_said_only() {
        contract::said_only();
    }

    /// The drift from the box's routes said this run after the first `from`, in order (each once).
    pub fn drift_since(from: usize) -> Vec<String> {
        kuvo_box::stand_in_contract::said_since(from)
    }

    /// Whether what it's sent and answers is held to the box's routes (`contract`), and if so,
    /// whether drift stops the run (tests; `--stand-in` only says it).
    fn held(&self) -> Option<bool> {
        (!self.state().newer).then(|| self.inner.replies == Replies::Never && contract::stops())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A bot and a session discussing a question across two computers.
    pub fn live_group_chat(&self) {
        let mira = self.state().bots.bots.iter().find(|bot| bot["id"] == "bot_mira").map_or(json!({"color":"sky","shape":"round","face":"calm"}), |bot| bot["look"].clone());
        let mut detail: Value = serde_json::from_str(include_str!("../../../box/crates/kuvo_protocol/tests/group_chats/detail.json")).unwrap();
        detail.as_object_mut().unwrap().remove("result");
        detail.as_object_mut().unwrap().remove("rest");
        detail["results"] = json!([]);
        detail["asks"] = json!([]);
        detail["deliveries"] = json!([]);
        let summary = &mut detail["summary"];
        summary.as_object_mut().unwrap().remove("end");
        summary["leader"] = "bot_mira".into();
        summary["otherMembers"] = json!([{"session":"ses_neon"}]);
        summary["sessionProviders"] = json!({"ses_neon":"codex"});
        summary["state"] = "discussing".into();
        summary["unread"] = false.into();
        summary["waitsForYou"] = 0.into();
        let leader = &mut detail["members"][0]["person"];
        leader["member"] = json!({"bot":"bot_mira"});
        leader["name"] = "Mira".into();
        leader["conversation"] = "ses_mira".into();
        leader["look"] = mira;
        detail["members"][1]["person"]["provider"] = "codex".into();
        detail["speaker"] = json!({"session":"ses_neon"});
        detail["status"] = "Neon is answering…".into();
        detail["line"] = json!({ "phase": "running", "mark": "look", "title": "Reading files", "order": 4,
            "line": { "step": "st_n2", "verb": "Reading", "object": "files", "running": true, "look": "work", "kind": "reading" } });
        detail["actions"] = json!({"send":true,"stop":true,"viewed":false});
        detail["page"] = json!({"after":0,"through":3,"more":false,"messages":[
            {"sequence":1,"at":123,"timeWords":"10:14","kind":"user","text":"What should people be able to find without Wi-Fi?"},
            {"sequence":2,"at":124,"timeWords":"10:15","kind":"speech","author":{"session":"ses_neon"},"text":"We already save titles and tags on this computer."},
            {"sequence":3,"at":125,"timeWords":"10:16","kind":"question","author":{"bot":"bot_mira"},"text":"Neon, can we search both without a connection?"}
        ]});
        detail["summary"]["activity"] = "Mira: Neon, can we search both without a connection?".into();
        self.state().live_group_chat = Some(detail);
    }

    /// Group chats as its list says them: each by its id and name, and what of its summary is said.
    pub fn list_group_chats(&self, chats: &[(&str, &str, Value)]) {
        self.live_group_chat();
        let mut state = self.state();
        let first = state.live_group_chat.as_ref().unwrap()["summary"].clone();
        state.group_chat_rows = chats.iter().map(|(id, name, said)| {
            let mut row = first.clone();
            row["groupChat"]["id"] = (*id).into();
            row["name"] = (*name).into();
            for (field, value) in said.as_object().unwrap() { row[field] = value.clone(); }
            row
        }).collect();
    }

    /// The last thing said in the listed group chat `id`.
    pub fn group_chat_said(&self, id: &str, text: &str) {
        self.group_chat_row(id, |row| row["activity"] = text.into());
    }

    /// Nobody in the listed group chat `id` is at work any more.
    pub fn group_chat_rests(&self, id: &str) {
        self.group_chat_row(id, |row| row["state"] = "resting".into());
    }

    fn group_chat_row(&self, id: &str, change: impl FnOnce(&mut Value)) {
        change(self.state().group_chat_rows.iter_mut().find(|row| row["groupChat"]["id"] == id).expect("it's listed"));
    }

    /// That group chat is `host`'s.
    pub fn group_chat_on(&self, id: &str, host: &str) {
        self.group_chat_row(id, |row| row["groupChat"]["host"] = host.into());
    }

    /// It's no longer in the list, though it's there.
    pub fn group_chat_unlisted(&self, id: &str) {
        self.group_chat_row(id, |row| row["unlisted"] = true.into());
    }

    /// Why no group chat can be renamed or deleted now.
    pub fn group_chats_held(&self, why: &str) {
        self.state().group_chat_held = Some(why.to_owned());
    }

    /// Why renaming or deleting a group chat fails, or that it works again.
    pub fn group_chats_refuse(&self, why: Option<&str>) {
        self.state().group_chat_refuses = why.map(str::to_owned);
    }

    /// What its group chat is called, once it has one.
    pub fn group_chat_is_called(&self, name: &str) {
        if let Some(detail) = &mut self.state().live_group_chat { detail["summary"]["name"] = name.into(); }
    }

    /// Who is in its group chat beside Mira: bots, then sessions by their names, each with the agent
    /// it runs on (none: its computer doesn't say). Each session has said something.
    pub fn group_chat_has(&self, bots: &[(&str, &str)], sessions: &[(&str, Option<&str>)]) {
        self.live_group_chat();
        let mut state = self.state();
        let Some(detail) = &mut state.live_group_chat else { return };
        let session = |name: &str| json!({ "session": format!("ses_{}", name.to_lowercase()) });
        let members = bots.iter().map(|(id, name)| (json!({ "bot": id }), *name, None)).chain(sessions.iter().map(|(name, agent)| (session(name), *name, *agent)));
        let (mut others, mut agents) = (Vec::new(), serde_json::Map::new());
        let member = detail["members"][1].clone();
        detail["members"].as_array_mut().unwrap().truncate(1);
        for (who, name, agent) in members {
            let mut member = member.clone();
            let person = member["person"].as_object_mut().unwrap();
            person.insert("member".into(), who.clone());
            person.insert("name".into(), name.into());
            person.remove("provider");
            if let Some(agent) = agent {
                person.insert("provider".into(), agent.into());
                agents.insert(who["session"].as_str().unwrap().into(), agent.into());
            }
            detail["members"].as_array_mut().unwrap().push(member);
            others.push(who);
        }
        detail["summary"]["otherMembers"] = others.into();
        detail["summary"]["sessionProviders"] = agents.into();
        let said = sessions.iter().enumerate().map(|(ix, (name, _))| {
            json!({ "sequence": ix + 1, "at": 124 + ix, "timeWords": "10:15", "kind": "speech", "author": session(name), "text": "Titles and tags are saved on this computer." })
        });
        detail["page"]["messages"] = said.collect::<Vec<_>>().into();
        detail["page"]["through"] = sessions.len().into();
        for field in ["speaker", "line"] {
            detail.as_object_mut().unwrap().remove(field);
        }
        detail["summary"]["state"] = "resting".into();
        detail["status"] = "".into();
    }

    /// The same chat with files of yours, from this computer and from another, and one a member
    /// couldn't open and then could.
    pub fn files_group_chat(&self) {
        self.live_group_chat();
        let mut state = self.state();
        let Some(detail) = &mut state.live_group_chat else { return };
        for over in ["speaker", "line"] {
            detail.as_object_mut().unwrap().remove(over);
        }
        detail["status"] = "".into();
        let file = |name: &str, size: u64, kind: &str, label: &str, path: Option<&str>| {
            let mut file = json!({"id":name,"name":name,"size":size,"kind":kind,"kindLabel":label,"computer":if path.is_some() { "Studio" } else { "Atlas" }});
            if let Some(path) = path {
                file["path"] = path.into();
                file["uri"] = kuvo_box::pictures::file_uri(path).into();
            }
            file
        };
        detail["page"] = json!({"after":0,"through":6,"more":false,"messages":[
            {"sequence":1,"at":123,"timeWords":"10:14","kind":"user","text":"Is this what we agreed for the pricing page?","files":[
                file("pricing-hero.png", 412_000, "picture", "PNG", Some("/Users/sam/Projects/website/shots/pricing-hero.png")),
                file("Booking.pdf", 184_000, "pdf", "PDF", Some("/Users/sam/Documents/Booking.pdf"))]},
            {"sequence":2,"at":124,"timeWords":"10:15","kind":"notice","text":"Neon couldn’t open Booking.pdf: Studio is off or offline."},
            {"sequence":3,"at":125,"timeWords":"10:16","kind":"notice","text":"Neon has Booking.pdf now."},
            {"sequence":4,"at":126,"timeWords":"10:17","kind":"speech","author":{"session":"ses_neon"},"text":"It is. The dates match too."},
            {"sequence":5,"at":127,"timeWords":"10:18","kind":"user","text":"And these, from Atlas.","files":[
                file("map.png", 96_000, "picture", "PNG", None), file("Plan.key", 2_400_000, "file", "KEY", None)]},
            {"sequence":6,"at":128,"timeWords":"10:19","kind":"speech","author":{"bot":"bot_mira"},"text":"I put it together."}
        ]});
        detail["summary"]["activity"] = "Mira: I put it together.".into();
    }

    /// The same chat, waiting.
    pub fn waiting_group_chat(&self, what: GroupWaits) {
        self.live_group_chat();
        let mut state = self.state();
        let Some(detail) = &mut state.live_group_chat else { return };
        if what != GroupWaits::Turn {
            for over in ["speaker", "line"] {
                detail.as_object_mut().unwrap().remove(over);
            }
        }
        let bot = |id: &str, name: &str, color: &str, shape: &str| {
            let mut member = detail["members"][0].clone();
            member["person"]["member"] = json!({"bot":id});
            member["person"]["name"] = name.into();
            member["person"]["look"] = json!({"color":color,"shape":shape,"face":"calm"});
            member
        };
        let docs = bot("bot_docs", "Docs Keeper", "violet", "gem");
        let mut away = bot("bot_wren", "Wren", "green", "bloom");
        away["person"]["computer"] = json!({"key":"keyLab","name":"lab","freshness":"unavailable","notice":"lab is offline"});
        let members = detail["members"].as_array_mut().unwrap();
        match what {
            GroupWaits::Leader | GroupWaits::FailedLeader => members.push(docs),
            GroupWaits::Leaders => members.extend([docs, away]),
            _ => {}
        }
        let leaders = json!([{"bot":"bot_docs"}]);
        let session = |why: &str, words: &str| json!({"id":"turn_4","kind":"turn","member":{"session":"ses_neon"},"leads":false,
            "since":125,"sinceWords":"12:58","why":why,"whyWords":words,"goOn":true,"leaders":[]});
        detail["summary"]["waiting"] = (what != GroupWaits::Turn).into();
        detail["waiting"] = match what {
            GroupWaits::Task => session("queued", "it answers after its current task"),
            GroupWaits::Computer | GroupWaits::Host => session("offline", "Atlas is offline"),
            GroupWaits::Limit => session("limit", "at its limit until 15:00"),
            GroupWaits::Turn => session("noReply", "no reply yet"),
            GroupWaits::Leader | GroupWaits::Leaders => json!({"id":"turn_4","kind":"turn","member":{"bot":"bot_mira"},"leads":true,
                "since":125,"sinceWords":"13:02","why":"noReply","whyWords":"no reply yet","goOn":false,"leaders":leaders}),
            GroupWaits::FailedLeader => Value::Null,
        };
        if what == GroupWaits::FailedLeader {
            detail.as_object_mut().unwrap().remove("waiting");
            detail["summary"].as_object_mut().unwrap().remove("waiting");
            detail["summary"]["state"] = "resting".into();
            detail["summary"]["attention"] = "Mira couldn’t go on: its sign-in has expired.".into();
            detail["rest"] = json!({"reason":"failed","at":126,"member":{"bot":"bot_mira"},"leaders":leaders});
            detail["actions"]["stop"] = false.into();
        }
        if what == GroupWaits::Host {
            detail["summary"]["freshness"] = "unavailable".into();
            detail["summary"]["notice"] = "Studio is offline.".into();
        }
    }

    /// A result that leaves a lot, by a leader that didn't keep it short.
    pub fn long_group_chat_result(&self) {
        self.rested_group_chat(0);
        let mut state = self.state();
        let said = state.live_group_chat.as_mut().and_then(|detail| detail["page"]["messages"].as_array_mut()?.last_mut()).unwrap();
        said["text"] = "**Search works without Wi-Fi for titles and tags first, and for what’s inside files as a second step.** Titles and tags are already saved on every computer, so nothing new has to be kept. The inside of files needs an index of its own, which Neon expects to take about 40 MB for 10,000 files. We looked at keeping everything on the server and dropped it, as it fails exactly when you need it.\n\n**What happens now:**\n\n- Neon: Build the local index for titles and tags\n- Mira: Write what search says while you’re offline\n- Argon: Measure the index of what’s inside files on a slow laptop\n\n**Still open:** Does it hold up with 100,000 files? Missing: a measurement.\n\n**Your call:**\n\n- How long is a file kept? Two weeks covers a holiday and stays small.\n- May it use the disk of a computer that’s nearly full? I’d say no.".into();
    }

    /// The same chat at rest after its result: what it leaves to the person is asked, then
    /// (`answered` 1) who does what, and with both answered (2) the work is under way.
    pub fn rested_group_chat(&self, answered: usize) {
        self.live_group_chat();
        let mut state = self.state();
        let Some(detail) = &mut state.live_group_chat else { return };
        for over in ["speaker", "line"] {
            detail.as_object_mut().unwrap().remove(over);
        }
        let fixture: Value = serde_json::from_str(include_str!("../../../box/crates/kuvo_protocol/tests/group_chats/detail.json")).unwrap();
        let mut result = fixture["result"].clone();
        result["leader"] = "bot_mira".into();
        result["summary"] = "Search works without Wi-Fi for titles and tags first. What’s inside files follows.".into();
        result["tasks"][0]["task"] = "Build the local index".into();
        let mut words = result["tasks"][0].clone();
        words["id"] = "task_words".into();
        words["member"] = json!({"bot":"bot_mira"});
        words["task"] = "Write what search says offline".into();
        result["tasks"].as_array_mut().unwrap().push(words);
        let mut asks = fixture["asks"].clone();
        for ask in asks.as_array_mut().unwrap() {
            ask["shown"]["from"] = json!({"name":"Mira","bot":"bot_mira"});
        }
        asks[0]["title"] = "How long is a file kept?".into();
        asks[0]["shown"]["title"] = "How long is a file kept?".into();
        asks[0]["shown"]["line"] = "Mira asks".into();
        asks[0]["questions"][0]["question"] = "How long is a file kept?".into();
        asks[0]["questions"][0]["options"] = json!([
            {"value":"Two weeks","label":"Two weeks","description":"Mira suggests it"},
            {"value":"Until the disk is nearly full","label":"Until the disk is nearly full","description":"Neon suggests it"}
        ]);
        for line in ["message", "shown", "proposal"] {
            let said = &mut asks[1][line];
            *if line == "message" { said } else { &mut said["line"] } = "Mira leads Offline search".into();
        }
        asks[1]["proposal"]["changes"] = json!([
            {"key":"task_search","title":"Neon","style":"line","now":"Build the local index","editable":false},
            {"key":"task_words","title":"Mira","style":"line","now":"Write what search says offline","editable":false,"bot":"bot_mira"}
        ]);
        let mut said = detail["page"]["messages"].as_array().unwrap().clone();
        let words = "**Titles and tags first.** Both are already on this computer, so search answers without Wi-Fi from the first day. What’s inside files follows.\n\n**What happens now:** Neon builds the local index, and I write what search says while you’re offline.\n\n**Your call:** How long is a file kept? I’d say two weeks: that covers a holiday, and it stays small.";
        said.push(json!({"sequence":4,"at":126,"timeWords":"2m","kind":"result","author":{"bot":"bot_mira"},"text":words,"resultId":"result_search"}));
        if answered > 0 {
            let answer = "Two weeks";
            said.push(json!({"sequence":5,"at":127,"timeWords":"now","kind":"user","text":answer,"answers":"How long is a file kept?"}));
        }
        if answered > 1 {
            for task in result["tasks"].as_array_mut().unwrap() {
                task["status"] = "started".into();
                task["words"] = "Working".into();
            }
            said.push(json!({"sequence":6,"at":128,"timeWords":"now","kind":"notice","text":"You handed out the work."}));
        }
        let left = asks.as_array().unwrap()[answered.min(2)..].to_vec();
        detail["summary"]["state"] = "resting".into();
        detail["summary"]["end"] = "decided".into();
        detail["summary"]["waitsForYou"] = left.len().into();
        detail["summary"]["activity"] = format!("Mira: {}", result["summary"].as_str().unwrap()).into();
        detail["asks"] = left.into();
        detail["rest"] = json!({"reason":"result","at":126,"member":{"bot":"bot_mira"}});
        detail["status"] = "".into();
        detail["actions"]["stop"] = false.into();
        detail["page"] = json!({"after":0,"through":said.last().unwrap()["sequence"],"more":false,"messages":said});
        detail["results"] = json!([result]);
        detail["result"] = result;
    }

    /// Its terminals' sockets can't be opened (`Some`: why, as the box's way there says it), or
    /// can again.
    pub fn terminals_not_here(&self, why: Option<&str>) {
        self.state().terminals.not_here = why.map(str::to_owned);
    }

    /// Its engine won't make a terminal now (`Some`: why), or will again.
    pub fn terminals_refused(&self, why: Option<&str>) {
        self.state().terminals.refuses = why.map(str::to_owned);
    }

    /// A new terminal is answered with this status and body (`None`: made again), as its way
    /// there says them.
    pub fn terminals_refused_as(&self, refused: Option<(u16, Value)>) {
        self.state().terminals.refuses_as = refused;
    }

    /// The way it's reached can't carry a socket (`Some`: why, as that way says it), for a
    /// terminal or the browser: or can again.
    pub fn sockets_not_here(&self, why: Option<&str>) {
        self.terminals_not_here(why);
    }

    pub fn browser_overview(&self) {
        self.state().browser.overview = true;
    }

    /// Its browser's pages zoom, as a box from 0.8.0 has them.
    pub fn browser_zooms(&self) {
        self.state().browser.zooms = true;
    }

    pub fn browser_icon(&self, host: &str, png: Vec<u8>) {
        self.state().browser.icons.insert(host.into(), png);
    }

    /// Its browser's keeper runs (the live view's socket opens), or doesn't.

    pub fn browser_running(&self, running: bool) {
        self.state().browser.running = running;
    }

    /// Its box answers the live view's request plainly (`Some`: its status and words, as a box
    /// reached a way that didn't carry the socket says them), or opens its socket again.
    pub fn browser_refuses(&self, refused: Option<(u16, &str)>) {
        self.state().browser.refused = refused.map(|(status, words)| (status, words.to_owned()));
    }

    /// Its browser's pages are now `pages` (`{active, pages}`, as `Kuvo.pages` says them): its open
    /// socket says so.
    pub fn browser_pages(&self, pages: Value) {
        let mut state = self.state();
        state.browser.pages = pages.clone();
        state.browser.say(browser::fact("Kuvo.pages", &pages));
    }

    /// What waited on the person for a page (`id`) is over: its open socket says so.
    pub fn browser_ask_closed(&self, id: &str) {
        self.state().browser.say(browser::fact("Kuvo.askClosed", &json!({ "id": id })));
    }

    /// A page's size is now `viewport` (`{targetId, width, height, scale, by}`): its open socket says so.
    pub fn browser_viewport(&self, viewport: Value) {
        let mut state = self.state();
        let target = viewport["targetId"].clone();
        state.browser.viewports.retain(|each| each["targetId"] != target);
        state.browser.viewports.push(viewport.clone());
        state.browser.say(browser::fact("Kuvo.viewport", &viewport));
    }

    /// Its browser sends a picture (`params`: the frame header's `{targetId, frameId, width,
    /// height, scrollX, scrollY}`) of `jpeg`.
    pub fn browser_frame(&self, params: Value, jpeg: &[u8]) {
        self.state().browser.say(browser::picture(&params, jpeg));
    }

    /// Its open browser socket says `method` with `params` (a password prompt, say).
    pub fn browser_says(&self, method: &str, params: Value) {
        self.state().browser.say(browser::fact(method, &params));
    }

    /// Its browser refuses a password prompt's answer with `why` (or answers it again).
    pub fn browser_refuses_prompts(&self, why: Option<&str>) {
        self.state().browser.refuses_prompts = why.map(str::to_owned);
    }

    /// Each command the app sent its browser, in order, as JSON.
    pub fn browser_sent(&self) -> Vec<Value> {
        self.state().browser.sent.clone()
    }

    /// Those of them for `method`: their params.
    pub fn browser_sent_of(&self, method: &str) -> Vec<Value> {
        self.browser_sent().into_iter().filter(|command| command["method"] == method).map(|command| command["params"].clone()).collect()
    }

    /// How many times its browser's socket was opened, and whether the app closed it.
    pub fn browser_opened(&self) -> (usize, bool) {
        let state = self.state();
        (state.browser.opened, state.browser.closed)
    }

    /// Its browser's socket ends (the keeper stopped, or the connection went): why, where said.
    pub fn browser_end(&self, why: Option<&str>) {
        if let Some(socket) = self.state().browser.socket.take() {
            let _ = socket.send_blocking(SocketMessage::Ended(why.map(str::to_owned)));
        }
    }

    /// The terminals it has now (made and not removed), by id.
    pub fn ptys(&self) -> Vec<String> {
        self.state().terminals.ids()
    }

    /// The shell in terminal `id` prints `bytes`: its open socket brings them, and one opened later
    /// replays them first.
    pub fn pty_print(&self, id: &str, bytes: &[u8]) {
        let mut state = self.state();
        let Some(pty) = state.terminals.get(id) else { return };
        pty.printed.extend_from_slice(bytes);
        if let Some(socket) = &pty.socket {
            let _ = socket.send_blocking(SocketMessage::Text(bytes.to_vec()));
        }
    }

    /// The shell in terminal `id` exits with `code`: its socket ends, as the engine's does.
    pub fn pty_exit(&self, id: &str, code: i64) {
        let mut state = self.state();
        let Some(pty) = state.terminals.get(id) else { return };
        pty.info["status"] = json!("exited");
        pty.info["exitCode"] = json!(code);
        if let Some(socket) = pty.socket.take() {
            let _ = socket.send_blocking(SocketMessage::Ended(None));
        }
    }

    /// Terminal `id`'s socket drops, its shell still running (the connection went).
    pub fn pty_drop(&self, id: &str) {
        let mut state = self.state();
        if let Some(socket) = state.terminals.get(id).and_then(|pty| pty.socket.take()) {
            let _ = socket.send_blocking(SocketMessage::Ended(Some("The connection closed.".into())));
        }
    }

    /// What was typed in terminal `id`, as it went, in order.
    pub fn pty_typed(&self, id: &str) -> Vec<String> {
        self.state().terminals.get(id).map(|pty| pty.typed.clone()).unwrap_or_default()
    }

    /// Each size terminal `id` was told it's drawn at, in order (rows, columns).
    pub fn pty_sizes(&self, id: &str) -> Vec<(u16, u16)> {
        self.state().terminals.get(id).map(|pty| pty.sizes.clone()).unwrap_or_default()
    }

    pub fn feedback_offline(&self, offline: bool) {
        self.state().feedback_offline = offline;
    }

    /// It has a feedback draft, kept without the version and system.
    pub fn feedback_kept(&self, message: &str) {
        self.state().feedback_draft = Some(json!({"message": message}));
    }

    /// Its own version can't be read.
    pub fn feedback_versionless(&self, versionless: bool) {
        self.state().feedback_versionless = versionless;
    }

    /// Its feedback draft can't be read.
    pub fn feedback_unread(&self, unread: bool) {
        self.state().feedback_unread = unread;
    }

    /// Every request it was sent, in order.
    pub fn seen(&self) -> Vec<Seen> {
        self.state().seen.clone()
    }

    /// What a followed command printed so far (all of it once `done`), as its computer says it.
    pub fn print_output(&self, text: &str, done: bool) {
        self.state().emit("output", json!({ "text": text, "done": done }));
    }

    /// Those it was sent to `route` (a path without its query).
    pub fn seen_at(&self, method: &str, route: &str) -> Vec<Seen> {
        self.seen().into_iter().filter(|seen| seen.method == method && seen.path.split('?').next() == Some(route)).collect()
    }

    /// It brings bots over (`bots.import`): OpenClaw and Hermes Agent found, with Herald, Sage and
    /// Docs Keeper (brought over before, with something new) in one, Scout and Quill in the other.
    pub fn bot_import(&self) {
        self.state().bot_import = bot_import::BotImport::sample();
    }

    /// The sources it finds (none: nothing found).
    pub fn bot_import_sources(&self, sources: Vec<Value>) {
        self.state().bot_import.sources = sources;
    }

    /// The bots its previews show.
    pub fn bot_import_bots(&self, bots: Vec<bot_import::Sample>) {
        self.state().bot_import.bots = bots;
    }

    /// The next apply finds its preview expired (past its 15 minutes); the preview after that
    /// shows `next` (none: the same as before).
    pub fn bot_import_expires(&self, next: Option<Vec<bot_import::Sample>>) {
        let mut state = self.state();
        state.bot_import.expire_next = true;
        state.bot_import.next_bots = next;
    }

    /// Bringing the bot `key` over fails, in the box's words.
    pub fn bot_import_fails(&self, key: &str, reason: &str) {
        self.state().bot_import.fail.insert(key.to_owned(), reason.to_owned());
    }

    /// Clears a forced failure for `key` (so Try Again succeeds).
    pub fn bot_import_unfail(&self, key: &str) {
        self.state().bot_import.fail.remove(key);
    }

    /// Holds an import run mid-way (first `finished` bots done, next working, rest waiting).
    pub fn bot_import_hold(&self, finished: Option<usize>) {
        self.state().bot_import.hold_at = finished;
    }

    /// Finishes a held import run and adds any newly made bots to the sidebar.
    pub fn bot_import_finish_run(&self) {
        let mut state = self.state();
        let made = state.bot_import.finish_held();
        state.told("", Followed::BotImport);
        if !made.is_empty() {
            let now = state.made.unwrap_or_else(now_ms);
            for (id, name, look, job) in made {
                state.bots.bots.push(bot_import::made_bot(&id, &name, look, &job, now));
            }
            state.sync_bots();
        }
    }

    /// Marks the current import run unseen (as if it finished while away).
    pub fn bot_import_unseen(&self) {
        self.state().bot_import.set_unseen();
    }

    /// Key or channel `id` (`key:NAME`, `channel:NAME`) is done now: the key is in the Vault, or
    /// the channel connected again.
    pub fn bot_import_done(&self, id: &str) {
        self.state().bot_import.set_done(id);
    }

    /// The setup's notices, oldest first, as the merged feed says them, for system notifications
    /// ([`StandIn::bell_frame`]; it isn't followed here: tests hand the frames on).
    pub fn tell_notices(&self, notices: Vec<Value>) {
        self.state().bell.notices = notices;
    }

    /// The bell's own rows (`bell`), newest first, each as the box words it: its frames carry them,
    /// what's seen and dismissed marked so, and their counts.
    pub fn list_bell(&self, rows: Vec<Value>) {
        self.state().bell.rows = rows;
    }

    /// It offers Update All (`updateAll`), as given.
    pub fn offer_update_all(&self, update_all: Option<Value>) {
        self.state().bell.update_all = update_all;
    }

    /// The bell as `kuvo/setup/notices/events` says it now, held to that route's contract.
    pub fn bell_frame(&self) -> Value {
        let frame = self.state().bell.frame();
        contract::line("kuvo/setup/notices/events", &frame, contract::stops());
        frame
    }

    /// The bell's notices told seen, and those dismissed (Clear All's too), by id.
    pub fn bell_marks(&self) -> (Vec<String>, Vec<String>) {
        let state = self.state();
        let sorted = |ids: &std::collections::HashSet<String>| {
            let mut ids: Vec<String> = ids.iter().cloned().collect();
            ids.sort();
            ids
        };
        (sorted(&state.bell.seen), sorted(&state.bell.dismissed))
    }

    /// A session's facts changed (as its box would say), and the list's followers hear it.
    pub fn set_facts(&self, session: &str, change: impl FnOnce(&mut Value)) {
        let mut state = self.state();
        if let Some(facts) = state.sessions.get_mut(session) {
            change(facts);
        }
        state.list_changed();
    }

    /// What runs for `session` besides its turn from now on (`{commands, subagents}`, as
    /// `kuvo/work/background/<session>` answers), and what each command printed; its followers hear it.
    pub fn set_background(&self, session: &str, background: Value, printed: &[(&str, &str)]) {
        let mut state = self.state();
        for (id, text) in printed {
            state.work_bars.printed.insert((*id).to_owned(), (*text).to_owned());
        }
        state.work_bars.background.insert(session.to_owned(), background);
        state.background_changed();
    }

    /// What `session`'s `GET api/session/<id>` says of its context from now on (PROTOCOL.md,
    /// "Session context"): `{used, window?, summarizeAt?}`.
    pub fn set_context(&self, session: &str, context: Value) {
        self.state().contexts.insert(session.to_owned(), context);
    }

    /// The summary control on the conversation's header.
    pub fn set_summarize(&self, session: &str, summarize: Value) {
        self.add_agent_session(session);
        self.state().summarize.insert(session.to_owned(), summarize);
    }

    /// What the owner will say after a Save or Reset. A refusal has just a message.
    pub fn summary_reply(&self, session: &str, value: &str, reply: Value) {
        self.state().summary_replies.insert((session.to_owned(), value.to_owned()), reply);
    }

    /// Older rows of Activity's lists can't be read, or can again.
    pub fn older_rows_fail(&self, fail: bool) {
        self.state().work_bars.pages_fail = fail;
    }

    /// `session`'s subagents that are done, newest first (as `kuvo/work/subagents/<session>` lists
    /// them under `done`).
    pub fn set_subagents_done(&self, session: &str, done: Vec<Value>) {
        self.state().panel.done.insert(session.to_owned(), done);
    }

    /// A side chat `side` beside `main` (`kuvo.sideOf`), titled `title`, at work or not, with
    /// `messages`, oldest first: a session of its own in `main`'s folder, on its model, listed only
    /// with it (`kuvo/sessions/<main>/sides`).
    pub fn add_side_chat(&self, main: &str, side: &str, title: &str, running: bool, messages: Vec<Value>, updated: f64) {
        let mut state = self.state();
        let directory = state.sessions.get(main).and_then(|facts| facts["directory"].as_str()).unwrap_or(HOME).to_owned();
        state.sessions.insert(side.to_owned(), json!({ "kind": "hidden", "sideOf": main, "directory": directory, "title": title, "created": updated, "updated": updated, "running": running }));
        let model = state.models.get(main).cloned().unwrap_or(json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
        state.models.insert(side.to_owned(), model);
        state.messages.insert(side.to_owned(), messages);
        if running {
            state.running.insert(side.to_owned());
        }
        state.list_changed();
    }

    /// A side chat `side` beside `main`, as it reads at `t`: the question (with `picture`, a file
    /// as a message carries it), its agent reading the conversation, fetching a page and reading a
    /// file, and its answer at length; `running`, still at it (the file being read, the answer
    /// coming).
    pub fn add_side_chat_example(&self, main: &str, side: &str, t: f64, running: bool, picture: Option<Value>) {
        let words = if picture.is_some() {
            "Does this error match what the conversation decided for a taken email? Check the RFC too."
        } else {
            "Does the 409 path match what the conversation decided for a taken email? Check the RFC too."
        };
        let mut question = user("msg_side_q", t, words);
        if let Some(picture) = picture {
            question["files"] = json!([picture]);
        }
        let answer = "Yes, mostly. The conversation settled on inserting first and treating Postgres's unique-violation (23505) as \"taken\", and the form does that: one round trip, and no gap where two sign-ups both pass a check.\n\nRFC 9110 says 409 is for a request that conflicts with the current state of the resource, which fits an email that already has an account. Two things don't match yet:\n\n1. The message under the field says \"Something went wrong\" for every 409; the conversation wanted \"That email already has an account.\"\n2. The rate-limit bucket counts the 409 as a failed attempt, so three taken emails in a row lock the form for a minute.\n\nNeither needs the main conversation to stop: both are in `SignupForm.tsx`, lines 44–58.";
        let form = format!("{}/web/src/signup/Form.tsx", crate::stand_in::git::website());
        let mut content = vec![
            tool_with("call_side_1", "kuvo_read_conversation", "completed", json!({ "of": main }), json!({ "title": "Read the conversation", "output": "The user asked for 409 on a taken email; the agent made the insert catch 23505." })),
            tool_with("call_side_2", "webfetch", "completed", json!({ "url": "https://www.rfc-editor.org/rfc/rfc9110#name-409-conflict" }), json!({ "title": "Fetched rfc-editor.org" })),
            tool("call_side_3", "read", if running { "running" } else { "completed" }, json!({ "filePath": form })),
        ];
        let mut reply = json!({ "type": "assistant", "id": "msg_side_a", "time": { "created": t + 1000.0 }, "agent": "build", "content": [] });
        if running {
            content.push(json!({ "type": "text", "text": answer.split("\n\n").take(2).collect::<Vec<_>>().join("\n\n") }));
        } else {
            content.push(json!({ "type": "text", "text": answer }));
            reply["time"]["completed"] = json!(t + 30_000.0);
            reply["finish"] = json!("stop");
        }
        reply["content"] = json!(content);
        self.add_side_chat(main, side, "Does the 409 path match?", running, vec![question, reply], t + 30_000.0);
    }

    /// `session`'s messages as the box keeps them now, oldest first.
    pub fn messages_of(&self, session: &str) -> Vec<Value> {
        self.state().messages.get(session).cloned().unwrap_or_default()
    }

    /// The model `session` is on, as the box keeps it.
    pub fn model_of(&self, session: &str) -> Value {
        self.state().models.get(session).cloned().unwrap_or(Value::Null)
    }

    /// The side chats started here (`POST kuvo/sessions` with `side`), by their sessions.
    pub fn side_chats_of(&self, main: &str) -> Vec<String> {
        self.state().side_chats(main).into_iter().map(|side| side["session"].as_str().unwrap_or_default().to_owned()).collect()
    }

    /// Whether Full Access was confirmed here.
    pub fn set_full_access(&self, full_access: bool) {
        self.state().settings.approval.full_access = full_access;
    }

    /// Whether your other computers can start work here.
    pub fn set_other_computers(&self, allowed: bool) {
        self.state().settings.approval.other_computers = allowed;
    }

    /// The mode a new conversation here starts in, as if it were the one picked last.
    pub fn set_first_mode(&self, approval: &str) {
        self.state().settings.approval.default = approval.to_owned();
    }

    /// `session`'s mode on the box, as last set.
    pub fn approval_of(&self, session: &str) -> Option<String> {
        self.state().work_bars.approvals.get(session).cloned()
    }

    /// Whether Full Access is confirmed here now.
    pub fn full_access(&self) -> bool {
        self.state().settings.approval.full_access
    }

    /// The commands stopped, in order.
    pub fn stopped_commands(&self) -> Vec<String> {
        self.state().work_bars.stopped.clone()
    }

    /// How each new session was asked to start (`{session, worktree, approval}`), in order.
    pub fn starts(&self) -> Vec<Value> {
        self.state().starts.clone()
    }

    /// From now on, a message sent is answered as by an engine that isn't answering.
    pub fn fail_sends(&self) {
        self.state().sends_fail = true;
    }

    /// From now on, its copy of a message sent comes without the files sent with it.
    pub fn drop_files(&self) {
        self.state().drops_files = true;
    }

    /// A folder on its computer, at `path`, as `kuvo/folders?files=1` lists it: its folders' and
    /// files' names.
    pub fn put_folder(&self, path: &str, folders: Vec<&'static str>, files: Vec<&'static str>) {
        self.state().git.get_or_insert_with(git::Git::new).folders.insert(path.to_owned(), Ok((folders, files)));
    }

    /// A file on its computer, at `path`, for `kuvo/file`.
    pub fn put_file(&self, path: &str, bytes: Vec<u8>) {
        self.state().files.insert(path.to_owned(), bytes);
    }

    /// `id`, a sub-session of `lead` in its folder: a subagent, but for what `facts` says
    /// (a side chat's `kind` and `sideOf`; a started session's `kind`, `project` and `line`).
    pub fn add_sub_session(&self, lead: &str, id: &str, title: &str, at: f64, facts: Value) {
        let mut state = self.state();
        let mut row = json!({ "kind": "subagent", "directory": state.sessions[lead]["directory"], "title": title, "created": at, "updated": at });
        if facts["kind"].is_null() {
            row["parent"] = json!(lead);
        }
        row.as_object_mut().unwrap().extend(facts.as_object().cloned().unwrap_or_default());
        state.sessions.insert(id.to_owned(), row);
        let model = state.models.get(lead).cloned().unwrap_or(json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
        state.models.insert(id.to_owned(), model);
        state.list_changed();
    }

    /// Every coding agent at work in the lists, and sessions your bots started: many in the website's
    /// project, a few in the API's and in Chats. One of them waits on you.
    pub fn with_bots_sessions(&self) {
        let now = self.state().made.unwrap_or_default();
        let titles = ["Read the new sign-ups", "Weekly dependency check", "Answer the pricing question", "Look for broken links", "Summarise yesterday’s errors", "Draft the release notes"];
        let bots = ["bot_inbox", "bot_docs", "bot_release"];
        let agents = ["claude-code", "codex", "gemini", "opencode"];
        let mut state = self.state();
        let website = format!("{HOME}/Projects/website");
        let api = format!("{HOME}/Projects/api");
        for ix in 0..46_usize {
            let ago = (ix as f64 + 1.) * 47. * MINUTE;
            let mut facts = json!({ "kind": "project", "project": website, "directory": website, "title": titles[ix % titles.len()], "created": now - ago - HOUR, "updated": now - ago, "bot": bots[ix % bots.len()] });
            match ix {
                0 => facts["running"] = json!(true),
                1 => facts["unread"] = json!(now - ago),
                40..44 => (facts["project"], facts["directory"]) = (json!(api), json!(api)),
                44.. => {
                    facts["kind"] = json!("chat");
                    facts.as_object_mut().unwrap().remove("project");
                }
                _ => {}
            }
            state.sessions.insert(format!("ses_by_bot_{ix}"), facts);
        }
        for (ix, (_, facts)) in state.sessions.iter_mut().filter(|(_, facts)| facts["kind"] != "bot").enumerate() {
            facts["agent"] = json!(agents[ix % agents.len()]);
        }
        state.list_changed();
    }

    /// So many of the Work Queue's items need you.
    pub fn queue_needs(&self, items: usize) {
        self.state().areas.queue_needs = items;
    }

    /// A project of yours at `folder`, as the box lists each that has a session.
    pub fn add_project(&self, folder: &str, name: &str) {
        let mut state = self.state();
        state.projects.insert(folder.to_owned(), json!({ "name": name }));
        state.list_changed();
    }

    /// `session` is a coding agent's subagent of `parent`, whose approval it runs with.
    /// It's listed on `parent`'s facts (`subagents`), as the box lists them.
    pub fn subagent_of(&self, session: &str, parent: &str) {
        let mut state = self.state();
        state.work_bars.parents.insert(session.to_owned(), parent.to_owned());
        if let Some(facts) = state.sessions.get_mut(parent) {
            facts["subagents"] = json!([session]);
        }
        state.list_changed();
    }

    /// `message` (as the engine has one) added at the end of `session`'s conversation.
    pub fn add_message(&self, session: &str, message: Value) {
        let mut state = self.state();
        state.worded = None;
        state.messages.entry(session.to_owned()).or_default().push(message);
    }

    /// Puts `message` in the place of the one with its id (as a read finds it from now on).
    pub fn replace_message(&self, session: &str, message: Value) {
        let mut state = self.state();
        state.worded = None;
        let messages = state.messages.entry(session.to_owned()).or_default();
        match messages.iter_mut().find(|each| each["id"] == message["id"]) {
            Some(each) => *each = message,
            None => messages.push(message),
        }
    }

    /// From now on, it turns every message sent down, in these words (`409`): each says Not sent,
    /// with Retry and Edit, rather than waiting for it.
    pub fn refuse_sends(&self, words: &str) {
        self.state().sends_refused = Some(words.to_owned());
    }

    /// From now on, it turns every edited message down (`edit-resend`, `409`) in these words; `None`
    /// takes them again.
    pub fn refuse_edits(&self, words: Option<&str>) {
        self.state().edits_refused = words.map(str::to_owned);
    }

    /// From now on, messages sent go again (after `fail_sends` or `refuse_sends`).
    pub fn sends_go(&self) {
        let mut state = self.state();
        state.sends_fail = false;
        state.sends_refused = None;
    }

    /// From now on, no model runs here (`kuvo/models/offered` says `starting: null`).
    pub fn nothing_runs(&self) {
        self.state().nothing_runs = true;
    }

    /// From now on, it says this of `session`'s model (`kuvo/sessions/models`); null leaves it out.
    pub fn set_model_state(&self, session: &str, state: Value) {
        self.state().model_states.insert(session.to_owned(), state);
    }

    /// Whether its sessions' models can be read (`kuvo/sessions/models` answers `503` while not).
    pub fn models_readable(&self, readable: bool) {
        self.state().models_fail = !readable;
    }

    /// The selected model in the session's header, independent of its readiness row.
    pub fn set_header_model(&self, session: &str, model: Value) {
        self.state().models.insert(session.to_owned(), model);
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// An older computer's catalog, as it sends it over the wire.
    pub fn set_offered_answer(&self, offered: Value) {
        self.state().offered_override = Some(offered);
    }

    /// From now on it looks for new models, and the lines under its lists stand like this
    /// (`kuvo/models/look`). Those following its models are told.
    pub fn set_look(&self, look: Value) {
        let mut state = self.state();
        state.look = Some(look);
        state.emit("model.updated", json!({}));
    }

    /// How its lines stand once a person asks for new models.
    pub fn set_look_pressed(&self, look: Value) {
        self.state().look_pressed = Some(look);
    }

    /// Your starred models, from now on.
    pub fn set_starred(&self, starred: Vec<(&str, &str)>) {
        self.state().starred = starred.into_iter().map(|(provider, id)| json!({ "providerID": provider, "id": id })).collect();
    }

    /// Your starred models, as it keeps them now.
    pub fn starred(&self) -> Vec<(String, String)> {
        self.state().starred.iter().map(|each| (each["providerID"].as_str().unwrap_or_default().to_owned(), each["id"].as_str().unwrap_or_default().to_owned())).collect()
    }

    /// `count` more models besides, from other providers (a box with hundreds).
    pub fn more_models(&self, count: usize) {
        self.state().more_models = count;
    }

    /// Your accounts with Claude Code from now on, by name and plan, its own sign-in first: each
    /// lists Claude Code's models, as `claude-code` and `claude-code@account<N>`.
    pub fn claude_accounts(&self, accounts: &[(&str, Option<&str>)]) {
        self.state().claude_accounts = accounts.iter().map(|(name, plan)| ((*name).to_owned(), plan.map(str::to_owned))).collect();
    }

    /// Codex's models are offered from now on (`codex-cli`), each with its efforts, and Fast where
    /// it has it.
    pub fn offers_codex(&self) {
        self.state().codex = true;
    }

    /// Grok Build's models are offered from now on (`cursor`, its id since it was called Cursor).
    pub fn offers_grok_build(&self) {
        self.state().grok_build = true;
    }

    /// Antigravity's models are offered from now on (`antigravity`), each named with its agent, as
    /// it names them.
    pub fn offers_antigravity(&self) {
        self.state().antigravity = true;
    }

    /// A model with a long name and efforts is offered from now on (`openrouter/long-preview`).
    pub fn offers_a_long_name(&self) {
        self.state().long_name = true;
    }

    /// The speed picked for `provider`, as `kuvo/models/speed` keeps it (`None`: Standard, or
    /// never picked).
    pub fn speed_of(&self, provider: &str) -> Option<String> {
        self.state().speeds.get(provider).and_then(|speed| speed.as_str().map(str::to_owned))
    }

    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It keeps no stars, as a box before `models.starred`.
    pub fn keeps_no_stars(&self) {
        self.state().no_stars = true;
    }

    /// Whether the coding agents' bridge can say its models (`known.agents`).
    pub fn agents_known(&self, known: bool) {
        self.state().agents_unknown = !known;
    }

    /// What `session` waits on you for, from now on (as the box words each ask).
    pub fn set_asks(&self, session: &str, asks: Vec<Value>) {
        self.set_asks_before_shown(session, asks.into_iter().enumerate().map(|(at, ask)| shown::complete(session, at, ask)).collect());
    }

    /// The same from a computer whose Kuvo doesn't send `shown` yet.
    pub fn set_asks_before_shown(&self, session: &str, asks: Vec<Value>) {
        let mut state = self.state();
        state.asks.insert(session.to_owned(), asks);
        state.told(session, Followed::Asks);
    }

    /// The next prompt suggested in `session` after the answer `id`, or none.
    pub fn suggest(&self, session: &str, suggestion: Option<(&str, &str)>) {
        let mut state = self.state();
        match suggestion {
            Some((id, text)) => state.suggestions.insert(session.to_owned(), (id.to_owned(), text.to_owned())),
            None => state.suggestions.remove(session),
        };
        state.told(session, Followed::Suggestion);
    }

    /// Those following what's suggested in `session` now.
    pub fn follows_suggestions(&self, session: &str) -> usize {
        self.state().followers.values().filter(|(followed, what, _)| followed == session && *what == Followed::Suggestion).count()
    }

    /// On a peer with just one open conversation, count transcript, Activity and other session
    /// subscriptions separately. The stand-in forwards a peer's transcript to its event stream.
    pub fn conversation_feeds(&self, session: &str) -> (usize, usize, usize) {
        let state = self.state();
        let activity = state.work_bars.session_followers.values().filter(|(id, _)| id == session).count();
        let others = state.followers.values().filter(|(id, _, _)| id == session).count();
        (state.events.len(), activity, others)
    }

    pub fn follows_library(&self) -> bool {
        !self.state().library.followers.is_empty()
    }

    pub fn follows_marketplace(&self) -> bool {
        !self.state().marketplace.turn_followers.is_empty()
    }

    pub fn follows_project_choices(&self) -> bool {
        self.state().followers.values().any(|(_, what, _)| *what == Followed::ProjectChoices)
    }

    pub fn follows_bot_import(&self) -> bool {
        self.state().followers.values().any(|(_, what, _)| *what == Followed::BotImport)
    }

    pub fn activity_sections_followed(&self, session: &str) -> usize {
        self.state().followers.values().filter(|(id, what, _)| {
            id == session && matches!(what, Followed::Wakes | Followed::Outputs | Followed::OutputPictures)
        }).count()
    }

    /// Its desktop has no place for Kuvo's icon.
    pub fn without_tray(&self) {
        self.state().settings.tray_missing = true;
    }

    /// A box from before it suggested anything: no such route, and no row in Settings.
    pub fn without_suggestions(&self) {
        let mut state = self.state();
        state.no_suggestions = true;
        state.settings.no_suggestions = true;
    }

    /// A change of when sessions are archived is refused with these words (or taken, again).
    pub fn refuse_archive(&self, why: Option<&str>) {
        self.state().settings.archive_refused = why.map(str::to_owned);
    }

    /// When sessions are archived can't be read (or can, again).
    pub fn set_archive_unread(&self, unread: bool) {
        self.state().settings.archive_unread = unread;
    }

    /// Settings says why the picked model makes no suggestions here, with `sign_in`'s Sign In where that helps.
    pub fn stop_suggestions(&self, why: &str, sign_in: Option<(&str, &str)>) {
        let sign_in = sign_in.map(|(account, name)| json!({ "id": "signIn", "title": "Sign In", "placement": "button", "style": "default", "busyWords": "Signing in…",
            "accountAction": { "kind": "signIn", "account": account, "side": "agents", "name": name, "label": name } }));
        self.state().suggestions_stopped = Some((why.to_owned(), sign_in));
    }

    /// `session`'s queue held by a Stop (`true`) until Resume, or going on.
    pub fn pause_queue(&self, session: &str, paused: bool) {
        let mut state = self.state();
        if paused {
            state.paused.insert(session.to_owned());
        } else {
            state.paused.remove(session);
        }
        state.told(session, Followed::Queue);
    }

    /// The usage limit `session`'s queue is held at (`limit`, #5631), or none.
    pub fn queue_limit(&self, session: &str, limit: Option<Value>) {
        let mut state = self.state();
        match limit {
            Some(limit) => state.queue_limits.insert(session.to_owned(), limit),
            None => state.queue_limits.remove(session),
        };
        state.told(session, Followed::Queue);
    }

    /// `session` held at its agent's usage limit, as a box from #5631 says it, at `now`: `waiting`
    /// (three, one from another agent), `alone` (none waiting), `you` (an account that can cost
    /// money), `folder` (gone, after the reset), `went` (it went on since), or `narrow`/`opened`
    /// (as `waiting`).
    pub fn usage_limit(&self, session: &str, state: &str, now: f64) {
        let stand_in = self;
        let account = "Claude Code · Max";
        let notice = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 hours, 18 minutes.";
        let read = |id: &str, file: &str| json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": file }, "content": [{ "type": "text", "text": "…" }] } });
        stand_in.add_message(session, json!({ "type": "user", "id": "msg_lim_u", "time": { "created": now - 600_000. }, "text": "Move the settings page onto the dark mode tokens." }));
        stand_in.add_message(session, json!({ "type": "assistant", "id": "msg_lim_a", "time": { "created": now - 590_000., "completed": now - 560_000. }, "agent": "build", "finish": "stop",
            "metadata": { "kuvo": { "limitWords": [3], "stepGroups": [{ "key": "msg_lim_a#1", "parts": [1, 2], "line": "Read 2 files", "done": "Read 2 files" }] } },
            "content": [
                { "type": "text", "text": "Reading the theme files first." },
                read("t_lim1", "/Users/sam/Projects/website/src/theme/tokens.ts"),
                read("t_lim2", "/Users/sam/Projects/website/src/settings/Theme.tsx"),
                { "type": "text", "text": notice },
            ] }));
        // (As the box says its end: its words, the newest live while it's held.)
        stand_in.add_message(session, json!({ "type": "idle", "id": "msg_lim_i", "time": { "created": now - 559_000. }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger",
            "metadata": { "kuvo": { "limit": { "scope": "plan", "said": { "title": "Usage limit reached", "account": account, "past": (state == "went").then_some("continued with Claude Opus 5.5"), "live": state != "went" } } } } }));
        if state == "went" {
            stand_in.add_message(session, json!({ "type": "assistant", "id": "msg_lim_b", "time": { "created": now - 60_000., "completed": now - 50_000. }, "agent": "build", "finish": "stop",
                "content": [{ "type": "text", "text": "Back at it: the settings page now reads its colors from the dark mode tokens." }] }));
            return;
        }
        let (goes, said) = match state {
            "you" => ("you", json!({ "title": "Usage limit", "account": account, "row": "waits for you", "status": "Waits for you",
                "note": "Kuvo doesn't know when this limit resets, and trying again could cost money. Send them when you're ready." })),
            "folder" => ("you", json!({ "title": "Usage limit", "account": account, "row": "waits for you", "status": "Waits for you",
                "note": "The limit reset, but this conversation’s folder is gone, so nothing was sent. Send or remove them." })),
            _ => ("reset", json!({ "title": "Usage limit", "account": account, "row": "goes on at 15:11", "status": "Goes on at 15:11", "countdown": "in 2h 18m" })),
        };
        stand_in.pause_queue(session, true);
        stand_in.queue_line(session, Some("You've hit your limit. It resets at 3:11 PM."));
        if state == "folder" {
            stand_in.queue_waits_for_you(session, Some(json!({ "reason": "folder", "since": now - 60_000., "said": said })));
        } else {
            stand_in.queue_limit(session, Some(json!({ "since": now - 559_000., "resetsAt": now + 8_280_000., "goesOn": goes, "scope": "plan", "account": account, "said": said })));
        }
        stand_in.queue_bar(session, json!({ "running": {}, "idle": { "go": { "id": "resume", "title": "Send All Now", "tooltip": "Send the waiting messages now, one after another" } } }));
        let actions = json!({ "running": { "go": { "id": "now", "title": "Send Now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] },
            "idle": { "go": { "id": "now", "title": "Send Now", "tooltip": "Send it now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] } });
        let item = |id: &str, words: &str, from: Option<(&str, &str)>| {
            let mut item = json!({ "id": id, "words": words, "files": [], "from": from.map(|(name, _)| name), "on": "box", "delivery": "queue", "held": false, "shownIn": "composer", "actions": actions });
            if let Some((_, session)) = from {
                item["fromSession"] = json!(session);
            }
            item
        };
        let items = match state {
            "alone" => Vec::new(),
            "you" | "folder" => vec![item("msg_lim_w1", "Keep the old colors behind a setting for a week", None)],
            _ => vec![
                item("msg_lim_w1", "Keep the old colors behind a setting for a week", None),
                item("msg_lim_w2", "The design review moved to Thursday: the contrast check can wait until then.", Some(("Mira", "ses_signup"))),
                item("msg_lim_w3", "And check the toggle on the iPad width too", None),
            ],
        };
        stand_in.set_queue(session, items);
    }

    /// What waits for the person in `session`'s queue after a limit reset (`waitsForYou`), or none.
    pub fn queue_waits_for_you(&self, session: &str, waits: Option<Value>) {
        let mut state = self.state();
        match waits {
            Some(waits) => state.queue_waits.insert(session.to_owned(), waits),
            None => state.queue_waits.remove(session),
        };
        state.told(session, Followed::Queue);
    }

    /// Why `session`'s queue waits, as its box says it (its engine being updated), or none.
    pub fn queue_line(&self, session: &str, line: Option<&str>) {
        let mut state = self.state();
        match line {
            Some(line) => state.queue_lines.insert(session.to_owned(), line.to_owned()),
            None => state.queue_lines.remove(session),
        };
        state.told(session, Followed::Queue);
    }

    /// `session`'s agent takes nothing partway through its turn, as its box says with the queue.
    pub fn takes_nothing_mid_turn(&self, session: &str) {
        let mut state = self.state();
        state.reads_at_the_end.insert(session.to_owned());
        state.told(session, Followed::Queue);
    }

    /// What `session`'s queue says over it in each state (`bar`), as a box from #5616 says it.
    pub fn queue_bar(&self, session: &str, bar: Value) {
        let mut state = self.state();
        state.queue_bars.insert(session.to_owned(), bar);
        state.told(session, Followed::Queue);
    }

    /// Whether `session` runs, as its engine says (`api/session/active`).
    pub fn set_running(&self, session: &str, running: bool) {
        let mut state = self.state();
        if running {
            state.running.insert(session.to_owned());
        } else {
            state.running.remove(session);
        }
        if let Some(facts) = state.sessions.get_mut(session) {
            facts["running"] = json!(running);
        }
        state.list_changed();
    }

    /// The turn `session` is in from now on, by the message that began it, told as a box tells it.
    pub fn begin_turn(&self, session: &str, turn: &str) {
        self.state().turns.insert(session.to_owned(), turn.to_owned());
        self.set_running(session, true);
        self.state().emit("session.execution.started", json!({ "sessionID": session, "turn": turn }));
    }

    /// Steer and Send Now as they were asked of its queue (`steer <id>`, `now <id>`), in order.
    pub fn queue_asked(&self) -> Vec<String> {
        self.state().queue_asked.clone()
    }

    /// Hold renewals as they were asked of its queue (`renew <id>`), in order.
    pub fn queue_renewed(&self) -> Vec<String> {
        self.state().queue_renewed.clone()
    }

    /// `session`'s queue as its box shows it now.
    pub fn queue_of(&self, session: &str) -> Vec<Value> {
        self.state().queues.get(session).cloned().unwrap_or_default()
    }

    /// The agent took `item` from `session`'s queue: it's in the conversation now, as written.
    pub fn deliver_waiting(&self, session: &str, item: &str) {
        self.deliver_waiting_at(session, item, false);
    }

    /// The agent took it, even while an edit is open here (a box that had already handed it on).
    pub fn deliver_waiting_anyway(&self, session: &str, item: &str) {
        self.deliver_waiting_at(session, item, true);
    }

    fn deliver_waiting_at(&self, session: &str, item: &str, anyway: bool) {
        let mut state = self.state();
        if !anyway && state.editing.contains(&(session.to_owned(), item.to_owned())) {
            return;
        }
        state.editing.remove(&(session.to_owned(), item.to_owned()));
        let Some(queue) = state.queues.get_mut(session) else { return };
        let Some(at) = queue.iter().position(|row| row["id"] == json!(item)) else { return };
        let gone = queue.remove(at);
        let message = user(item, now_ms(), gone["words"].as_str().unwrap_or_default());
        state.messages.entry(session.to_owned()).or_default().push(message);
        state.emit("session.inbox.delivered", json!({ "sessionID": session, "inboxID": item }));
        state.told(session, Followed::Queue);
    }

    pub fn set_queue(&self, session: &str, items: Vec<Value>) {
        let mut state = self.state();
        state.queues.insert(session.to_owned(), items);
        state.told(session, Followed::Queue);
    }

    /// `session`'s project as its box says it now (`project` on its page; none: never placed), told
    /// as its box tells it (`project.updated`).
    pub fn set_project(&self, session: &str, project: Option<Value>) {
        let mut state = self.state();
        match project {
            Some(project) => state.placed.insert(session.to_owned(), project),
            None => state.placed.remove(session),
        };
        state.emit("project.updated", json!({ "sessionID": session }));
    }

    /// What was asked of placements and bring-backs, in order: `{route, body}`.
    pub fn project_calls(&self) -> Vec<Value> {
        self.state().project_calls.clone()
    }

    /// The projects a session can start in on `computer` (by its key), as this box lists them
    /// (`projects.startable`): `[{name, computer, directory, start, placed}]`.
    pub fn set_startable(&self, computer: &str, projects: Value) {
        self.state().startable.insert(computer.to_owned(), projects);
    }

    /// An engine event, to those following the engine's events.
    pub fn emit(&self, kind: &str, data: Value) {
        self.state().emit(kind, data);
    }

    /// From now on, `session` is held as moving to another computer (with `words`), or released (`None`).
    pub fn hold_session(&self, session: &str, words: Option<&str>) {
        let mut state = self.state();
        match words {
            Some(words) => {
                state.held_sessions.insert(session.to_owned(), words.to_owned());
                if let Some(facts) = state.sessions.get_mut(session) {
                    facts["away"] = json!(true);
                }
            }
            None => {
                state.held_sessions.remove(session);
                if let Some(facts) = state.sessions.get_mut(session) {
                    facts.as_object_mut().map(|m| m.remove("away"));
                }
            }
        }
        state.list_changed();
    }

    /// Marks `session` as archived by the engine itself (`time.archived`), so only the engine can bring it back.
    pub fn set_engine_archived(&self, session: &str, engine_archived: bool) {
        let mut state = self.state();
        if engine_archived {
            state.engine_archived.insert(session.to_owned());
            if let Some(facts) = state.sessions.get_mut(session) {
                facts["archived"] = json!(true);
            }
        } else {
            state.engine_archived.remove(session);
        }
        state.list_changed();
    }

    /// The changed files of the repository at `root` from now on (each as `kuvo/git/files` lists
    /// one), and its followers hear it.
    pub fn set_git_files(&self, root: &str, files: Vec<Value>) {
        let mut state = self.state();
        if let Some(repo) = state.git.as_mut().and_then(|git| git.repos.get_mut(root)) {
            repo.files = files;
        }
        state.git_changed(root);
    }

    /// A file's diff from now on, as `kuvo/git/changes` sends it.
    pub fn set_git_patch(&self, root: &str, path: &str, patch: &str) {
        if let Some(repo) = self.state().git.as_mut().and_then(|git| git.repos.get_mut(root)) {
            repo.patches.insert(path.to_owned(), patch.to_owned());
        }
    }

    /// Staged files outside the folder from now on, and what git is in the middle of there.
    pub fn set_git_state(&self, root: &str, staged_elsewhere: usize, underway: Option<&'static str>) {
        let mut state = self.state();
        if let Some(repo) = state.git.as_mut().and_then(|git| git.repos.get_mut(root)) {
            repo.staged_elsewhere = staged_elsewhere;
            repo.underway = underway;
        }
        state.git_changed(root);
    }

    /// The next commit that pushes lands, but its push doesn't go through.
    pub fn fail_next_push(&self) {
        if let Some(git) = self.state().git.as_mut() {
            git.push_fails = true;
        }
    }

    /// From now on, a merge stops on these files, and nothing is merged.
    pub fn merges_conflict(&self, files: &[&str]) {
        if let Some(git) = self.state().git.as_mut() {
            git.conflicts = files.iter().map(|file| (*file).to_owned()).collect();
        }
    }

    /// Adds the sessions whose pull requests are in the states the usual ones aren't (changes
    /// requested, waiting for review, closed, conflicts): with them every one of the nine shows.
    pub fn with_every_pull_state(&self) {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        let (api, mobile) = (format!("{HOME}/Projects/api"), format!("{HOME}/Projects/mobile"));
        for (id, folder, title, ago, branch, pull) in [
            ("ses_cors", &api, "Allow the dashboard origin in CORS", 3.0 * HOUR, "cors-dashboard-origin", pulls::changes_requested()),
            ("ses_keys", &api, "Rotate the session signing keys", DAY, "rotate-signing-keys", pulls::waiting_review()),
            ("ses_cache", &api, "Cache the pricing endpoint", 6.0 * DAY, "cache-pricing", pulls::closed()),
            ("ses_deeplinks", &mobile, "Deep links for invite emails", 2.0 * DAY, "invite-deep-links", pulls::conflicts()),
        ] {
            let facts = json!({ "kind": "project", "project": folder, "directory": folder, "title": title, "created": now - ago - HOUR, "updated": now - ago, "branch": branch, "pull": pull });
            state.sessions.insert(id.to_owned(), facts);
            state.models.insert(id.to_owned(), json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
        }
        state.list_changed();
    }

    fn fill(&self, now: f64) {
        let mut state = self.state();
        state.made = Some(now);
        state.settings.finishes = self.inner.replies == Replies::Live;
        let website = format!("{HOME}/Projects/website");
        let api = format!("{HOME}/Projects/api");
        let mobile = format!("{HOME}/Projects/mobile");
        let infra = format!("{HOME}/Projects/infra");
        let chats = format!("{HOME}/.kuvo-code/chats");
        state.projects.insert(website.clone(), json!({ "name": "Website", "updated": now - 2.0 * MINUTE }));
        state.projects.insert(api.clone(), json!({ "name": "API", "updated": now - 20.0 * MINUTE }));
        state.projects.insert(mobile.clone(), json!({ "name": "Mobile", "updated": now - 2.0 * DAY }));
        state.projects.insert(infra.clone(), json!({ "name": "Infra" }));

        let add = |state: &mut State, id: &str, folder: &str, title: &str, ago: f64, extra: Value| {
            let kind = if folder == chats { "chat" } else { "project" };
            let mut facts = json!({ "kind": kind, "directory": folder, "title": title, "created": now - ago - HOUR, "updated": now - ago });
            if kind == "project" {
                facts["project"] = json!(folder);
            }
            if let (Some(facts), Some(extra)) = (facts.as_object_mut(), extra.as_object()) {
                facts.extend(extra.clone());
            }
            state.sessions.insert(id.to_owned(), facts);
            state.models.insert(id.to_owned(), json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
        };
        // Each session with a pull request has the state its computer picks (`with_every_pull_state`
        // adds the sessions for the rest of the nine).
        add(&mut state, "ses_signup", &website, "Fix the sign-up form wiping on a taken email", 2.0 * MINUTE, json!({ "running": true, "branch": "fix/signup-taken-email", "pull": pulls::running() }));
        add(&mut state, "ses_dark", &website, "Dark mode for the settings page", 2.0 * HOUR, json!({ "branch": "dark-mode-settings", "pull": pulls::draft() }));
        add(&mut state, "ses_cms", &website, "Move the blog to the new CMS", DAY, json!({ "asked": now - 3.0 * HOUR }));
        add(&mut state, "ses_lighthouse", &website, "Get the Lighthouse score above 90", 3.0 * DAY, json!({ "branch": "lighthouse-90", "pull": pulls::merged() }));
        add(&mut state, "ses_limits", &api, "Rate limits per API key", 20.0 * MINUTE, json!({ "asked": now - 15.0 * MINUTE, "branch": "rate-limits-per-key", "pull": pulls::failing() }));
        add(&mut state, "ses_webhook", &api, "Flaky webhook retry test", 5.0 * HOUR, json!({ "branch": "webhook-retry-test", "pull": pulls::approved() }));
        add(&mut state, "ses_push", &mobile, "Push notifications on Android 15", 2.0 * DAY, json!({}));
        add(&mut state, "ses_recipes", &chats, "Recipe ideas for the weekend", 4.0 * HOUR, json!({}));
        add(&mut state, "ses_lifetimes", &chats, "Explain Rust lifetimes with an example", 8.0 * DAY, json!({}));
        // A subagent's session: the lists show it nowhere.
        add(&mut state, "ses_sub", &website, "Check the other forms", MINUTE, json!({ "kind": "subagent", "parent": "ses_signup", "messages": { "via": "parent" } }));
        state.models.insert("ses_recipes".into(), json!({ "providerID": "openai", "id": "gpt-6", "variant": "medium" }));
        state.running.insert("ses_signup".into());

        state.messages.insert("ses_signup".into(), signup(now));
        state.messages.insert("ses_limits".into(), limits(now));
        state.messages.insert("ses_lighthouse".into(), long_history(now));
        state.messages.insert("ses_recipes".into(), recipes(now));
        state.asks.insert("ses_cms".into(), vec![shown::complete("ses_cms", 0, cms_question())]);
        state.queues.insert("ses_signup".into(), signup_queue());
        // Dark mode is worked on in a worktree of the website, on a branch of its own.
        if let Some(facts) = state.sessions.get_mut("ses_dark") {
            facts["directory"] = json!(git::dark_mode_tree());
        }
        state.git = Some(git::Git::new());
        state.bots = bots::Bots::sample(now);
        state.queue = queue::Queue::sample(now);
        state.group_chat_rows = group_chats::sample(now);
        state.sync_bots();
    }
}

/// A step only the person can do on a page of its browser (`page`: its tab), as the box words it.
pub fn page_step(id: &str, page: &str) -> Value {
    let choice = |answer: &str, title: &str| json!({ "answer": answer, "title": title, "named": null, "placeholder": null, "help": null, "spoken": null });
    json!({
        "id": id, "kind": "permission", "keys": { "return": "once" }, "session": "ses_limits", "title": "Do one step on bank.example",
        "message": "Approve the transfer in the security check", "command": null, "files": [], "resources": [],
        "choices": [choice("once", "Done"), choice("reject", "I Can’t Now")],
        "shown": { "about": "page", "why": "Approve the transfer in the security check", "page": page }
    })
}

/// A code only the person has, for a page of its browser, as the box words it.
pub fn page_code(page: &str) -> Value {
    json!({
        "kind": "browser", "id": "browser_code", "session": "ses_limits", "title": "Enter the code bank.example sent you",
        "shown": { "about": "page", "yes": "Enter Code", "no": "I Can’t Now", "note": "The code goes into the page, not the chat.", "page": page },
        "questions": [{ "key": "code", "question": "Code", "masked": false, "multiple": false, "required": true, "custom": true }]
    })
}

/// A permission waiting in the rate limits' conversation: to install Redis's client.
pub fn redis_permission() -> Value {
    json!({
        "id": "per_redis", "kind": "permission", "keys": { "return": "once", "escape": "instead" }, "session": "ses_limits", "title": "Run this command?",
        "message": null, "command": "npm install ioredis@5 --save", "files": [], "resources": ["npm install ioredis@5 --save"],
        "choices": [
            { "answer": "once", "title": "Allow Once", "named": null, "placeholder": null, "help": null, "spoken": null },
            { "answer": "always", "title": "Always Allow", "named": "npm install", "placeholder": null, "help": null, "spoken": null },
            { "answer": "reject", "title": "Don’t Allow", "named": null, "placeholder": null, "help": null, "spoken": null },
            { "answer": "instead", "title": "Something Else…", "named": null, "placeholder": "Tell it what to do instead…", "help": null, "spoken": null }
        ]
    })
}

/// A project a bot asks to make, which it doesn't wait for. `picks`: no projects folder is picked
/// yet, so the card has the one to offer.
pub fn project_ask(picks: bool) -> Value {
    let mut card = json!({
        "id": "wak_tidepool", "kind": "permission", "posted": true, "keys": { "return": "once", "escape": "reject" }, "session": "ses_limits",
        "title": "Scout asks to make the project Tidepool", "message": "A new git repository in ~/Projects/tidepool.", "command": null, "files": [], "resources": [],
        "choices": [
            { "answer": "once", "title": "Allow Once", "named": null, "placeholder": null, "help": null, "spoken": null },
            { "answer": "always", "title": "Always Allow", "named": null, "placeholder": null, "help": null, "spoken": null },
            { "answer": "reject", "title": "Don’t Allow", "named": null, "placeholder": null, "help": null, "spoken": null }
        ]
    });
    if picks {
        card["message"] = json!("A new git repository in a folder named tidepool. New projects go in ~/Projects unless you choose another folder.");
        card["folder"] = json!({ "label": "New projects go in", "path": "/Users/sam/Projects" });
    }
    card
}

/// An item the rate limits' agent needs from the vault: Give for each item; Always Give makes a
/// grant, which a client makes sure is you first.
pub fn vault_ask() -> Value {
    json!({
        "id": "q_redis", "kind": "vault", "posted": true, "suggestedItem": "itm_redis", "suggestedTitle": "Let Scout use Staging Redis?", "keys": { "escape": "reject" }, "session": "ses_limits", "need": "item", "shown": { "from": { "name": "Scout", "provider": "claude-code", "bot": "bot_scout" } }, "title": "Scout needs the staging Redis password",
        "message": "To run the load test against staging.", "site": "redis.staging.example.com", "note": null,
        "choices": [
            { "answer": "once", "title": "Give", "named": "Staging Redis", "placeholder": null, "help": "Gives it “Staging Redis” this once", "spoken": "Give Staging Redis, this once", "item": "itm_redis" },
            { "answer": "always", "title": "Always Give", "named": "Staging Redis", "placeholder": null, "help": "Gives it “Staging Redis”, and lets this project use it from now on, without asking", "spoken": "Always give Staging Redis", "item": "itm_redis", "confirm": true },
            { "answer": "once", "title": "Give", "named": "Redis Cloud", "placeholder": null, "help": "Gives it “Redis Cloud” this once", "spoken": "Give Redis Cloud, this once", "item": "itm_cloud" },
            { "answer": "always", "title": "Always Give", "named": "Redis Cloud", "placeholder": null, "help": null, "spoken": null, "item": "itm_cloud", "confirm": true },
            { "answer": "reject", "title": "Don’t Allow", "named": null, "placeholder": null, "help": "It goes on without it", "spoken": null }
        ]
    })
}

/// A key request always offers entry. A taken name gets a numbered suggestion.
pub fn vault_ask_for_key(has_key: bool) -> Value {
    let (note, mut choices) = if has_key {
        (Value::Null, vec![
            json!({ "answer": "once", "title": "Give", "named": "OPENAI_API_KEY", "placeholder": null, "help": "Gives it “OPENAI_API_KEY” this once", "spoken": "Give OPENAI_API_KEY, this once", "item": "itm_openai" }),
            json!({ "answer": "always", "title": "Always Give", "named": "OPENAI_API_KEY", "placeholder": null, "help": "Gives it “OPENAI_API_KEY”, and lets Scout use it from now on, without asking", "spoken": "Always give OPENAI_API_KEY", "item": "itm_openai", "confirm": true }),
        ])
    } else {
        (json!("There’s no API key in this computer’s Vault to give it yet. To add one, open Settings › Vault and choose Give… under Waiting for You: it’s saved, then given to Scout."), Vec::new())
    };
    choices.push(json!({ "answer": "reject", "title": "Don’t Allow", "named": null, "placeholder": null, "help": "It goes on without it", "spoken": null }));
    let mut card = json!({
        "id": "q_openai", "kind": "vault", "keys": { "escape": "reject" }, "session": "ses_limits", "need": "item", "shown": { "from": { "name": "Scout", "provider": "claude-code", "bot": "bot_scout" } }, "title": "Scout needs an OpenAI API key",
        "message": "To run the embeddings check before the load test.", "site": null, "note": note, "choices": choices
    });
    card["addApiKey"] = json!({
        "name": if has_key { "OPENAI_API_KEY (2)" } else { "OPENAI_API_KEY" },
        "title": "Add an OpenAI API key for Scout?",
        "placeholder": "Paste API key", "saveAs": "Save in Vault as", "rename": "Rename", "done": "Done",
        "onlyHere": false, "storage": "Goes into your Vault, never into the chat.",
        "save": "Add and Allow", "saveFailed": "Check Vault before trying again.",
        "answerFailed": "The item is saved. Check the request in Vault."
    });
    card
}

/// A private entry, with no choice to give the item to the agent.
pub fn vault_ask_to_save(taken: bool) -> Value {
    let mut card = vault_ask_for_key(false);
    let mut form = card.as_object_mut().unwrap().remove("addApiKey").unwrap();
    form["title"] = json!("Save the staging server’s API key in your Vault?");
    form["name"] = json!("STAGING_API_KEY");
    form["save"] = json!("Save");
    form["storage"] = json!("Goes into your Vault, never into the chat, and Scout can’t use it.");
    form["answerFailed"] = json!("It’s saved in your Vault. Kuvo couldn’t let Scout know, so it may ask again.");
    card["shown"]["no"] = json!("Don’t Save");
    card["shown"]["title"] = form["title"].clone();
    card["posted"] = json!(true);
    card["title"] = json!("Scout asks you to save the staging server’s API key");
    card["message"] = json!("The release bot deploys with it from tomorrow.");
    card["note"] = json!("This app can’t save it yet. Save it in the Kuvo app on a computer with the latest version.");
    card["choices"][0]["title"] = json!("Don’t Save");
    card["saveItem"] = json!({"form":form,"kind":"api-key"});
    if taken {
        card["saveConflict"] = json!({"name":"STAGING_API_KEY","copy":"STAGING_API_KEY (2)",
            "notice":"“STAGING_API_KEY” is taken. Keep Both saves this as “STAGING_API_KEY (2)”. Replace deletes the old one, and nobody may use the new one yet.",
            "keepBoth":"Keep Both","replaceTitle":"Replace","replace":"v_stage:1:r1"});
    }
    card
}

/// A command a bot runs with vault items (`vault_run`, #5655): one card for the command and every
/// item it gets, the command drawn whole (`long`: one long enough to fold). With `asks`, an item
/// asks first, so Always Allow is offered for it; without, only the conversation's mode asks.
pub fn vault_run_ask(long: bool, asks: bool) -> Value {
    let request = "curl -sf https://api.openai.com/v1/embeddings -H \"Authorization: Bearer $OPENAI_API_KEY\" -H \"Content-Type: application/json\" -d '{\"model\": \"text-embedding-3-small\", \"input\": \"rate limits per API key: 100 requests a minute\"}' | jq '.data[0].embedding | length'";
    let command = if long {
        format!("set -euo pipefail\ncd services/api\nnode --version\nnpm --version\nnpm ci\nnpm run lint\nnpm run build\nnpm test -- --runInBand\nexport OPENAI_API_KEY\nnode scripts/seed-embeddings.js --source docs/ --batch 64 --model text-embedding-3-small\nnode scripts/check-embeddings.js --sample 20\n{request}\ngcloud auth activate-service-account --key-file \"$GCP_KEY\"\ngsutil cp out/embeddings.parquet gs://acme-staging/embeddings/\ngsutil ls -l gs://acme-staging/embeddings/\nrm -rf out\necho done")
    } else {
        request.to_owned()
    };
    let asks_title = if asks { "Let Scout use “OPENAI_API_KEY” and “GCP service account” for this command?" } else { "Let Scout use “OPENAI_API_KEY” for this command?" };
    let (title, once, always) = if asks {
        ("Scout wants to run a command with “OPENAI_API_KEY” and “GCP service account”", "Runs this command with “OPENAI_API_KEY” and “GCP service account”, this once", true)
    } else {
        ("Scout wants to run a command with “OPENAI_API_KEY”", "Runs this command with “OPENAI_API_KEY”, this once", false)
    };
    let mut choices = vec![json!({ "answer": "once", "title": "Allow Once", "named": null, "placeholder": null, "help": once, "spoken": "Allow once: run it" })];
    if always {
        choices.push(json!({ "answer": "always", "title": "Always Allow", "named": null, "placeholder": null, "help": "Runs it, and lets Scout use “GCP service account” from now on without asking for it. Commands are still asked about.", "spoken": "Always allow Scout to use “GCP service account”", "confirm": true }));
    }
    choices.push(json!({ "answer": "reject", "title": "Don’t Allow", "named": null, "placeholder": null, "help": "It goes on without it", "spoken": null }));
    json!({
        "id": "q_run", "kind": "vault", "keys": { "escape": "reject" }, "session": "ses_limits", "need": "use", "shown": { "from": { "name": "Scout", "provider": "claude-code", "bot": "bot_scout" }, "title": asks_title }, "title": title,
        "message": "To seed the staging search index before the load test.", "site": null, "note": null,
        "command": command, "choices": choices
    })
}

/// What waits behind the sign-up fix's run: one of yours, and a letter from a bot.
fn signup_queue() -> Vec<Value> {
    vec![
        json!({ "id": "msg_q1", "words": "Then do the same for the password field: keep it, and say what's wrong with it", "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false }),
        json!({ "id": "msg_q2", "words": "The design review is at 3: the error copy should match the new tone guide.", "files": ["tone-guide.pdf"], "from": "Mira", "on": "box", "delivery": "queue", "held": false }),
    ]
}

/// The file list for older clients.
const FILES: &[&str] = &["web/src/signup/Form.tsx", "web/src/signup/Form.test.tsx", "web/src/signup/schema.ts", "web/src/settings/Profile.tsx", "web/src/api/client.ts", "web/package.json", "README.md"];

/// The agent's question in the CMS move.
pub fn cms_question() -> Value {
    json!({
        "id": "frm_cms", "kind": "question", "session": "ses_cms", "title": "Question",
        "questions": [{
            "key": "q0", "title": "Old posts", "question": "The blog has 214 posts. Should the old URLs keep working once they move?",
            "options": [
                { "value": "redirect", "label": "Redirect them", "description": "301s from each old URL to its new one" },
                { "value": "keep", "label": "Keep the old URLs", "description": "the CMS serves them as they are" },
                { "value": "drop", "label": "Let them go", "description": null }
            ],
            "multiple": false, "custom": true, "required": true
        }]
    })
}

/// The messages of the session at work: a finished turn, then one under way.
fn signup(now: f64) -> Vec<Value> {
    let t = now - 30.0 * MINUTE;
    vec![
        user("msg_s1", t, "Users say the sign-up form gets completely wiped if the email is already taken. Can you look?"),
        json!({ "type": "assistant", "id": "msg_s2", "time": { "created": t + 1000.0, "completed": t + 25_000.0 }, "agent": "build", "model": { "providerID": "anthropic", "id": "claude-opus-5-5" }, "finish": "stop", "content": [
            { "type": "reasoning", "text": "The form likely resets its state on any error from the server, not only on success.", "time": { "created": t + 1000.0, "completed": t + 3000.0 } },
            tool("call_1", "read", "completed", json!({ "filePath": "/Users/sam/Projects/website/src/components/SignupForm.tsx" })),
            tool_with("call_2", "grep", "completed", json!({ "pattern": "reset\\(" }), json!({ "content": [{ "type": "text", "text": "Found 3 matches\nweb/src/signup/Form.tsx:\n  Line 48:     reset();\n  Line 71:   const { reset, setError } = useForm();\nweb/src/settings/Profile.tsx:\n  Line 33:     reset(profile);" }] })),
            { "type": "text", "text": "Found it. When the server answers **409** (the email is taken), the error path calls `reset()` before it shows the message, so every field is cleared:\n\n```tsx\n} catch (error) {\n  reset();\n  setError(error.message);\n}\n```\n\nMoving `reset()` into the success path keeps what was typed. Want me to do that, and put the error under the email field?" }
        ] }),
        json!({ "type": "idle", "id": "msg_s3", "time": { "created": t + 25_000.0 }, "outcome": "succeeded" }),
        // Another agent's message, and the box's note of a session's news, as their box keeps them.
        json!({ "type": "user", "id": "msg_s3a", "time": { "created": t + 60_000.0 }, "text": "[From &Check the other forms] The profile form has the same bug.", "metadata": { "kuvo": { "parts": {
            "words": "The profile form has the same bug: `Profile.tsx` calls `reset(profile)` on any error, so a taken username clears it too.\n\nI left it alone; it's yours if you want it in the same fix.",
            "mail": { "name": "Check the other forms", "session": "ses_sub" } } } } }),
        json!({ "type": "user", "id": "msg_s3b", "time": { "created": t + 90_000.0 }, "text": "[Session finished] \"Write a test for a taken email\" in website (address ses_sub3), after 2 min:\nAdded signup.taken.test.ts; it fails on main and passes with the fix.", "metadata": { "kuvo": {
            "note": { "from": "Its sessions", "line": "“Write a test for a taken email” finished" },
            "news": [{ "session": "ses_sub3", "title": "Write a test for a taken email", "status": "finished", "said": "Added signup.taken.test.ts; it fails on main and passes with the fix." }] } } }),
        // A wake-up of its own, as its box marks it on the page.
        json!({ "type": "user", "id": "msg_s3c", "time": { "created": t + 100_000.0 }, "text": "[Wake-up] Check the preview deploy: open its URL, sign up with a taken email, and say whether the form keeps what was typed.\n\nIf it's still building, schedule another wake-up in 10 minutes.", "metadata": { "kuvo": {
            "wake": { "summary": "Check the preview deploy", "note": "Check the preview deploy: open its URL, sign up with a taken email, and say whether the form keeps what was typed.\n\nIf it's still building, schedule another wake-up in 10 minutes." } } } }),
        user("msg_s4", t + 120_000.0, "Keep what they typed, and say which field is wrong"),
        json!({ "type": "assistant", "id": "msg_s5", "time": { "created": t + 121_000.0 }, "agent": "build", "model": { "providerID": "anthropic", "id": "claude-opus-5-5" }, "content": [
            // Kuvo's own tool, by the title its box gives it.
            json!({ "type": "tool", "id": "call_k1", "name": "kuvo_read_conversation", "title": "Read Check the other forms’s conversation", "doing": "Reading Check the other forms’s conversation", "state": { "status": "completed", "input": { "of": "Check the other forms" } } }),
            tool("call_r2", "read", "completed", json!({ "filePath": "/Users/sam/Projects/website/src/components/SignupForm.tsx" })),
            tool_with("call_3", "edit", "completed", json!({ "filePath": "/Users/sam/Projects/website/src/components/SignupForm.tsx" }), json!({ "metadata": { "files": [{ "file": "web/src/signup/Form.tsx", "additions": 4, "deletions": 2, "status": "modified", "patch": SIGNUP_PATCH }] } })),
            tool_with("call_t1", "shell", "failed", json!({ "command": "npx tsc --noEmit" }), json!({ "error": "error TS2304: Cannot find name 'setFieldError'.\nFound 1 error." })),
            tool_with("call_4", "shell", "completed", json!({ "command": "npm test -- signup" }), json!({ "content": [{ "type": "text", "text": test_output() }], "metadata": { "exit": 0 } })),
            { "type": "text", "text": "Moved the reset into the success path, and the 409 now sets the error on the email field. The sign-up tests pass; checking the lint" },
            tool("call_r3", "read", "completed", json!({ "filePath": "web/.eslintrc.json" })),
            tool("call_5", "shell", "running", json!({ "command": "npm run lint" }))
        ] }),
    ]
}

/// A conversation waiting on you.
fn limits(now: f64) -> Vec<Value> {
    let t = now - 40.0 * MINUTE;
    vec![
        user("msg_l1", t, "Add rate limits per API key: 100 requests a minute, with a header saying what's left."),
        json!({ "type": "assistant", "id": "msg_l2", "time": { "created": t + 1000.0, "completed": t + 40_000.0 }, "agent": "build", "finish": "stop", "content": [
            tool("call_l1", "read", "completed", json!({ "filePath": "api/src/middleware/auth.ts" })),
            tool("call_l2", "glob", "completed", json!({ "pattern": "api/src/**/*.ts" })),
            { "type": "text", "text": "There are two places this could live:\n\n1. **In the auth middleware**, where the key is already read. Simple, but each server counts on its own.\n2. **In Redis**, shared by every server, with a sliding window.\n\nYou run three servers behind the load balancer, so only the second gives a real 100 a minute. Should I add Redis for it?" }
        ] }),
        json!({ "type": "idle", "id": "msg_l3", "time": { "created": t + 40_000.0 }, "outcome": "succeeded" }),
    ]
}

fn recipes(now: f64) -> Vec<Value> {
    let t = now - 5.0 * HOUR;
    vec![
        user("msg_r1", t, "Three dinner ideas for Saturday, vegetarian, under an hour."),
        json!({ "type": "assistant", "id": "msg_r2", "time": { "created": t + 1000.0, "completed": t + 9000.0 }, "agent": "build", "finish": "stop", "content": [
            { "type": "text", "text": "- **Mushroom risotto** with lemon and thyme (45 min)\n- **Chickpea and spinach curry** with rice (35 min)\n- **Sheet-pan gnocchi** with peppers and feta (30 min)" }
        ] }),
        json!({ "type": "idle", "id": "msg_r3", "time": { "created": t + 9000.0 }, "outcome": "succeeded" }),
    ]
}

/// A long conversation, more than one page.
fn long_history(now: f64) -> Vec<Value> {
    let start = now - 4.0 * DAY;
    let audits = ["the images", "the fonts", "the scripts", "the CSS", "the caching", "the third-party tags"];
    let mut messages = Vec::new();
    for turn in 0..70 {
        let t = start + turn as f64 * 10.0 * MINUTE;
        let what = audits[turn % audits.len()];
        messages.push(user(&format!("msg_h{turn:03}a"), t, &format!("Look at {what} next (pass {}).", turn / audits.len() + 1)));
        messages.push(json!({ "type": "assistant", "id": format!("msg_h{turn:03}b"), "time": { "created": t + 1000.0, "completed": t + 20_000.0 }, "agent": "build", "finish": "stop", "content": [
            { "type": "text", "text": format!("Checked {what}. The score went from {} to {}.", 60 + turn / 3, 61 + turn / 3) }
        ] }));
        messages.push(json!({ "type": "idle", "id": format!("msg_h{turn:03}c"), "time": { "created": t + 20_000.0 }, "outcome": "succeeded" }));
    }
    messages
}

fn user(id: &str, at: f64, words: &str) -> Value {
    let parts = json!({ "words": words });
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": words, "metadata": { "kuvo": { "parts": parts } } })
}

fn tool(id: &str, name: &str, status: &str, input: Value) -> Value {
    json!({ "type": "tool", "id": id, "name": name, "state": { "status": status, "input": input } })
}

/// A tool step with more to its state: what it printed (`content`), what it changed (`metadata`).
fn tool_with(id: &str, name: &str, status: &str, input: Value, more: Value) -> Value {
    let mut step = tool(id, name, status, input);
    if let (Some(state), Some(more)) = (step["state"].as_object_mut(), more.as_object()) {
        state.extend(more.clone());
    }
    step
}

/// The sign-up form's fix, as the engine keeps an edit's changes.
const SIGNUP_PATCH: &str = "Index: web/src/signup/Form.tsx\n===================================================================\n--- web/src/signup/Form.tsx\n+++ web/src/signup/Form.tsx\n@@ -44,9 +44,11 @@ export function SignupForm() {\n   async function save(values: Values) {\n     try {\n       await api.post(\"/accounts\", values);\n+      reset();\n     } catch (error) {\n-      reset();\n-      setError(error.message);\n+      if (error.status === 409) {\n+        setError(\"email\", { message: \"That email already has an account.\" });\n+      }\n     }\n   }\n \n";

/// What the sign-up tests printed: long enough to fold.
fn test_output() -> String {
    let mut lines = vec!["> web@2.4.0 test".to_owned(), "> vitest run signup".to_owned(), String::new(), " RUN  v3.2.4 /Users/sam/Projects/website/web".to_owned(), String::new()];
    let cases = ["keeps what was typed when the email is taken", "says which field is wrong", "clears the form once the account is made", "shows the server's message for other errors", "doesn't send twice on a double click", "trims spaces around the email", "accepts a plus in the email", "asks for a longer password", "remembers the plan picked", "focuses the first field with an error"];
    for (n, case) in cases.iter().enumerate() {
        lines.push(format!(" ✓ signup/Form.test.tsx > SignupForm > {case} {}ms", 12 + n * 7));
    }
    lines.extend([String::new(), " Test Files  1 passed (1)".to_owned(), "      Tests  10 passed (10)".to_owned(), "   Start at  10:42:17".to_owned(), "   Duration  1.84s (transform 210ms, setup 0ms, collect 640ms, tests 96ms)".to_owned()]);
    lines.join("\n")
}

/// A cursor's words, as the box says them (`s<shown>.<step>`): how far a project's list shows, and
/// how many times "Show more" opened it.
fn shown_of(cursor: &str) -> Option<(usize, u32)> {
    let (shown, step) = cursor.strip_prefix('s')?.split_once('.')?;
    Some((shown.parse().ok()?, step.parse().ok()?))
}

/// Chats or Pinned (`list`) of a list's sessions as the box cuts it: pinned first, then the newest,
/// "Show more" adding all the rest. `from` begins its cursor: `s` a box's own list, `m` the setup's.
fn cut_list(sessions: &Value, list: &str, shown: usize, from: char) -> Value {
    cut_beside(sessions, list, shown, from, &Under::new())
}

/// The rows a list has only under the session that started them, each with that one.
type Under = BTreeMap<String, String>;

/// Which those are, as the box says them: both in one project's list or in Chats, neither archived
/// nor pinned itself, and one step in at most.
fn under(sessions: &Value) -> Under {
    let beside = |id: &str| {
        let facts = &sessions[id];
        let over = facts["line"].as_array()?.last()?.as_str()?;
        let its = &sessions[over];
        let together = facts["kind"] == its["kind"] && (facts["kind"] == "chat" || (facts["kind"] == "project" && facts["project"] == its["project"]));
        let listed = |facts: &Value| facts["archived"] != true && facts["away"] != true;
        (together && facts["pinned"] != true && listed(facts) && listed(its)).then(|| over.to_owned())
    };
    sessions.as_object().into_iter().flatten().filter_map(|(id, _)| {
        let over = beside(id)?;
        let steps = std::iter::successors(Some(over.clone()), |id| beside(id)).take(101).count();
        (steps % 2 == 1 && steps < 101).then(|| (id.clone(), over))
    }).collect()
}

/// A project's list as far as `shown`, as the box pages it: pinned, then at work or waiting on
/// you, then newest; "Show more" adding 10, then twice as many each time. `from` begins its cursor.
fn project_page<'a>(sessions: impl Iterator<Item = (&'a String, &'a Value)>, project: &str, shown: usize, step: u32, from: char, under: &Under) -> Value {
    let all: Vec<(&String, &Value)> = sessions.filter(|(_, facts)| facts["kind"] == "project" && facts["archived"] != true && facts["project"] == project).collect();
    let busy = |facts: &Value| facts["running"] == true || facts["asked"].is_number();
    let rank = |id: &String, facts: &Value| {
        let under_it = || all.iter().any(|(sub, facts)| under.get(*sub) == Some(id) && busy(facts));
        if facts["pinned"] == true { 0 } else if busy(facts) || under_it() { 1 } else { 2 }
    };
    let updated = |facts: &Value| facts["updated"].as_f64().unwrap_or(0.);
    let mut rows: Vec<(u8, &String, &Value)> = all.iter().filter(|(id, _)| !under.contains_key(*id)).map(|(id, facts)| (rank(id, facts), *id, *facts)).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| updated(b.2).total_cmp(&updated(a.2))).then_with(|| a.1.cmp(b.1)));
    let ids: Vec<&String> = rows.iter().take(shown).map(|(_, id, _)| *id).collect();
    let count = (rows.len() - ids.len()).min(10 * 2usize.pow(step));
    let more = (count > 0).then(|| json!({ "cursor": format!("{from}{}.{}", shown + count, step + 1), "count": count }));
    json!({ "project": project, "sessions": ids, "total": rows.len(), "more": more })
}

/// Whether a bot started session `id`, itself or through one it started.
fn by_bot(sessions: &Value, id: &str) -> bool {
    let facts = &sessions[id];
    if facts["kind"] == "bot" { return false; }
    facts["bot"].is_string() || facts["line"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|lead| sessions[lead]["kind"] == "bot" || sessions[lead]["bot"].is_string())
}

/// The sessions bots started, apart from the rest (`bots=apart`): one you pinned stays in its list.
fn part_bots(sessions: &Value) -> (Value, Value) {
    let (theirs, yours): (serde_json::Map<_, _>, serde_json::Map<_, _>) = sessions.as_object().into_iter().flatten().map(|(id, facts)| (id.clone(), facts.clone()))
        .partition(|(id, facts)| facts["pinned"] != true && by_bot(sessions, id));
    (Value::Object(yours), Value::Object(theirs))
}

/// How many of the bots' sessions a project (or Chats) has, as `byBots` says.
fn by_bots_said(theirs: &Value, project: &str) -> Option<Value> {
    let its: Vec<&Value> = theirs.as_object().into_iter().flatten().map(|(_, facts)| facts)
        .filter(|facts| facts["archived"] != true && facts["away"] != true && if project == "chats" { facts["kind"] == "chat" } else { facts["kind"] == "project" && facts["project"] == project }).collect();
    let count = |holds: &dyn Fn(&Value) -> bool| its.iter().filter(|facts| holds(facts)).count();
    (!its.is_empty()).then(|| json!({ "total": its.len(), "working": count(&|facts| facts["running"] == true && !facts["asked"].is_number()), "unread": count(&|facts| facts["unread"].is_number()) }))
}

/// The list for an app that draws what a session started under it (`started=under`): each
/// project's list and Chats without those rows, and with `apart` without the bots' too.
fn list_under(listing: &mut Value, apart: bool) {
    let all = listing["sessions"].clone();
    let (sessions, theirs) = if apart { part_bots(&all) } else { (all, Value::Null) };
    let from = if apart { 'b' } else { 'u' };
    let under = under(&sessions);
    for (key, project) in listing["projects"].as_object_mut().into_iter().flatten() {
        if let Some(said) = by_bots_said(&theirs, key) {
            project["byBots"] = said;
        }
        let page = project_page(sessions.as_object().into_iter().flatten(), key, 6, 0, from, &under);
        project["shown"] = page["sessions"].clone();
        project["total"] = page["total"].clone();
        if page["more"].is_null() {
            project.as_object_mut().unwrap().remove("more");
        } else {
            project["more"] = page["more"].clone();
        }
    }
    if !listing["chats"].is_null() {
        listing["chats"] = cut_beside(&sessions, "chats", 6, from, &under);
        if let Some(said) = by_bots_said(&theirs, "chats") {
            listing["chats"]["byBots"] = said;
        }
    }
    for target in listing["unreadSessions"].as_array_mut().into_iter().flatten() {
        if target["root"].as_str().is_some_and(|root| theirs.get(root).is_some()) {
            target["byBot"] = json!(true);
        }
    }
}

fn cut_beside(sessions: &Value, list: &str, shown: usize, from: char, under: &Under) -> Value {
    let pinned = |facts: &Value| facts["pinned"] == json!(true);
    let updated = |facts: &Value| facts["updated"].as_f64().unwrap_or(0.);
    let holds = |facts: &Value| match list {
        "chats" => facts["kind"] == "chat",
        _ => pinned(facts) && matches!(facts["kind"].as_str(), Some("project" | "chat")),
    };
    let beside = |id: &String| list != "chats" || !under.contains_key(id);
    let mut rows: Vec<(&String, &Value)> = sessions.as_object().into_iter().flatten().filter(|(id, facts)| facts["archived"] != json!(true) && holds(facts) && beside(id)).collect();
    rows.sort_by(|a, b| pinned(b.1).cmp(&pinned(a.1)).then_with(|| updated(b.1).total_cmp(&updated(a.1))).then_with(|| a.0.cmp(b.0)));
    let ids: Vec<&String> = rows.iter().take(shown).map(|(id, _)| *id).collect();
    let mut said = json!({ "shown": ids, "total": rows.len() });
    if let Some(newest) = rows.iter().map(|(_, facts)| updated(facts)).max_by(f64::total_cmp) {
        said["updated"] = json!(newest);
    }
    if rows.len() > shown {
        said["more"] = json!({ "cursor": format!("{from}5000.0"), "count": rows.len() - shown });
    }
    said
}

/// Each session's sub-sessions, as the box says them: its subagents, its side chats and what it
/// started, those waiting on you first, then at work, then the newest.
fn say_subs(listing: &mut Value) {
    let Some(rows) = listing["sessions"].as_object_mut() else { return };
    let mut under: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (id, facts) in rows.iter() {
        let named = |key: &str| facts[key].as_str().map(str::to_owned);
        let lead = named("parent").or_else(|| named("sideOf")).or_else(|| facts["line"].as_array()?.last()?.as_str().map(str::to_owned));
        if let Some(lead) = lead.filter(|_| facts["archived"] != true && facts["away"] != true) {
            under.entry(lead).or_default().push(id.clone());
        }
        for sub in facts["subagents"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            under.entry(id.clone()).or_default().push(sub.to_owned());
        }
    }
    for (lead, mut subs) in under {
        subs.retain(|sub| rows.contains_key(sub));
        subs.sort_by_key(|sub| {
            let facts = &rows[sub];
            let rank = if facts["asked"].is_number() { 0 } else if facts["running"] == true { 1 } else { 2 };
            (rank, std::cmp::Reverse(facts["created"].as_f64().unwrap_or(0.) as u64), sub.clone())
        });
        subs.dedup();
        if let Some(facts) = rows.get_mut(&lead).filter(|facts| !subs.is_empty() && matches!(facts["kind"].as_str(), Some("project" | "chat"))) {
            facts["subSessions"] = json!(subs);
        }
    }
}

fn say_unread(listing: &mut Value) {
    let rows = listing["sessions"].as_object().cloned().unwrap_or_default();
    let listed = |facts: &Value| facts["archived"] != true && facts["away"] != true && facts["on"]["away"] != true;
    let targets: Vec<_> = rows.iter().filter(|(_, facts)| listed(facts) && facts["unread"].is_number()).filter_map(|(id, facts)| {
        // (A subagent's is found under the session it works for.)
        let root = if facts["kind"] == "subagent" { facts["parent"].as_str()? } else { id.as_str() };
        let over = rows.get(root).filter(|facts| listed(facts) && matches!(facts["kind"].as_str(), Some("project" | "chat")))?;
        let mut target = json!({"session":id,"root":root,"unread":facts["unread"]});
        if let Some(project) = over["project"].as_str() {
            target["project"] = json!(project);
        }
        Some(target)
    }).collect();
    listing["unreadSessions"] = json!(targets);
}

/// A list with what to call each of its rows, and Chats and Pinned, as the box says them beside it.
fn say_shown(listing: &mut Value, from: char) {
    for facts in listing["sessions"].as_object_mut().into_iter().flat_map(|rows| rows.values_mut()) {
        if facts["displayTitle"].is_null() {
            let title = facts["title"].as_str().filter(|title| !title.trim().is_empty()).unwrap_or("New Session").to_owned();
            facts["displayTitle"] = json!(title);
        }
    }
    for (directory, facts) in listing["projects"].as_object_mut().into_iter().flatten() {
        if facts["displayName"].is_null() {
            let named = facts["name"].as_str().or_else(|| directory.rsplit('/').next());
            let name = named.filter(|name| !name.is_empty()).unwrap_or(directory).to_owned();
            facts["displayName"] = json!(name);
        }
    }
    for list in ["chats", "pinned"] {
        let cut = cut_list(&listing["sessions"], list, 6, from);
        listing[list] = cut;
    }
}

impl State {
    /// A project's list as far as `shown` (`project_page`).
    fn page(&self, project: &str, shown: usize, step: u32) -> Value {
        project_page(self.sessions.iter(), project, shown, step, 's', &Under::new())
    }

    /// The session list, as a box says it: each project with its sums, and "Needs you".
    fn line(&self, full: bool) -> Value {
        let listed = |facts: &Value| matches!(facts["kind"].as_str(), Some("project" | "chat")) && facts["archived"] != json!(true);
        let mut projects = self.projects.clone();
        for (directory, project) in &mut projects {
            let its: Vec<&Value> = self.sessions.values().filter(|facts| listed(facts) && facts["project"] == json!(directory)).collect();
            // (One that waits on you isn't counted at work.)
            project["asking"] = json!(its.iter().filter(|facts| facts["asked"].is_number()).count());
            project["working"] = json!(its.iter().filter(|facts| facts["running"] == json!(true) && !facts["asked"].is_number()).count());
            // Its first six, as the box pages lists.
            let page = self.page(directory, 6, 0);
            project["shown"] = page["sessions"].clone();
            project["total"] = page["total"].clone();
            if !page["more"].is_null() {
                project["more"] = page["more"].clone();
            }
        }
        // The stand-in acts as the server; these are its archived-list answer rows.
        // (As the box groups them: projects', chats' and bots' own, never a side chat's or a subagent's.)
        let mut archived: Vec<(&String, &Value)> = self.sessions.iter().filter(|(_, facts)| facts["archived"] == json!(true) && matches!(facts["kind"].as_str(), Some("project" | "chat" | "bot"))).collect();
        archived.sort_by(|a, b| b.1["updated"].as_f64().unwrap_or(0.).partial_cmp(&a.1["updated"].as_f64().unwrap_or(0.)).unwrap_or(std::cmp::Ordering::Equal));
        let mut groups: Vec<Value> = Vec::new();
        for (id, facts) in archived {
            let kind = facts["kind"].as_str().unwrap_or("project");
            // (Chats have no folder in common: one group.)
            let directory = if kind == "chat" { "" } else { facts["project"].as_str().unwrap_or_else(|| facts["directory"].as_str().unwrap_or("")) };
            if let Some(group) = groups.iter_mut().find(|group| group["directory"] == directory && group["kind"] == kind) {
                group["sessions"].as_array_mut().unwrap().push(json!(id));
            } else {
                groups.push(json!({"directory": directory, "title": if kind == "chat" { "Chats" } else { projects.get(directory).and_then(|p| p["name"].as_str()).unwrap_or(directory) }, "kind": kind, "sessions": [id]}));
            }
        }
        let mut listed_sessions = self.sessions.clone();
        for facts in listed_sessions.values_mut() {
            if facts.get("atWork").is_none() {
                facts["atWork"] = json!(facts["running"] == true);
            }
        }
        let sessions = serde_json::from_value(json!(&listed_sessions)).unwrap_or_default();
        let listed_projects = serde_json::from_value(json!(projects)).unwrap_or_default();
        let order: Vec<String> = kuvo_box::sessions::sidebar(&sessions, &listed_projects).projects.into_iter().map(|group| group.directory).collect();

        for (id, unread) in &self.stale_unread {
            if let Some(facts) = listed_sessions.get_mut(id) {
                facts["unread"] = unread.clone();
            }
        }
        let mut said = json!({ "at": self.at.to_string(), "full": full, "sessions": listed_sessions, "projects": projects, "projectOrder": order, "startProject": order.first(), "needsYou": self.needs_you(), "archivedGroups": groups });
        say_unread(&mut said);
        if self.says_subs() { say_subs(&mut said); }
        if !self.older_lists {
            say_shown(&mut said, 's');
        }
        said
    }

    /// Whether it lists each session's sub-sessions: an older box (`set_lacks`) doesn't.
    fn says_subs(&self) -> bool {
        !self.lacks.iter().any(|name| name == kuvo_box::sessions::SUB_SESSIONS)
    }

    /// Whether it keeps the sessions bots started apart from yours, likewise.
    fn keeps_bots_apart(&self) -> bool {
        self.says_subs() && !self.lacks.iter().any(|name| name == kuvo_box::sessions::BY_BOTS)
    }

    /// The computer's name, as its `kuvo/info` says it.
    fn name(&self) -> String {
        self.name.clone().unwrap_or_else(|| if self.elsewhere { "build-linux".into() } else { NAME.into() })
    }

    /// The sessions waiting on you that the lists show, the one that asked last first, each with
    /// what it asks.
    fn needs_you(&self) -> Vec<Value> {
        let mut asked: Vec<(&String, f64)> = self
            .sessions
            .iter()
            .filter(|(_, facts)| matches!(facts["kind"].as_str(), Some("project" | "chat")) && facts["archived"] != json!(true))
            .filter_map(|(id, facts)| facts["asked"].as_f64().map(|asked| (id, asked)))
            .collect();
        asked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        asked.into_iter().map(|(session, _)| json!({ "session": session, "asks": areas::asks_of(session) })).collect()
    }

    /// One of the areas' answers (`kuvo/waiting`, `kuvo/computers`…), as it is now.
    fn area(&self, method: &str, route: &str) -> Option<(u16, Value)> {
        let route = if route == "kuvo/setup/waiting/counts" { "kuvo/waiting" } else { route };
        areas::answer(&self.areas, method, route, self.made.unwrap_or_else(now_ms), self.needs_you().len(), self.bots.asking())
    }

    /// Each bot's own conversation is one of the box's sessions (kind `bot`, which the lists show
    /// nowhere), and goes with its bot.
    /// What runs for `session` besides its turn, as `kuvo/work/background/<session>` says it: a
    /// bot's own conversation with its bot's work.
    fn background_of(&self, session: &str) -> Value {
        let now = self.made.unwrap_or_else(now_ms);
        self.work_bars.of(session, self.bots.conversation_work(session, now))
    }

    /// Those following what runs for each conversation (and the counts) hear it as it is now.
    fn background_changed(&mut self) {
        let now = self.made.unwrap_or_else(now_ms);
        let bots = &self.bots;
        self.work_bars.changed(&|session| bots.conversation_work(session, now));
    }

    fn sync_bots(&mut self) {
        let chiefs = self.bots.chief_gets_a_model();
        // Those following the bots hear them as they are now.
        if let Some((200, list)) = self.bots.answer("GET", "kuvo/bots", &|_| None, &Value::Null, &[], &self.marketplace, 0.) {
            let line = list.to_string();
            self.bots_followers.retain(|_, sender| sender.send(line.clone()).is_ok());
        }
        // (And a bot's conversation, what its work is now.)
        self.background_changed();
        let now = self.made.unwrap_or_else(now_ms);
        let theirs: Vec<(String, String, String, String)> = self.bots.bots.iter().filter_map(|bot| Some((bot["session"].as_str()?.to_owned(), bot["name"].as_str()?.to_owned(), bot["folder"].as_str()?.to_owned(), bot["id"].as_str()?.to_owned()))).collect();
        let before = self.sessions.len();
        self.sessions.retain(|id, facts| facts["kind"] != json!("bot") || theirs.iter().any(|(session, ..)| session == id));
        let mut changed = self.sessions.len() != before;
        for (session, name, folder, bot) in theirs {
            if !self.sessions.contains_key(&session) {
                self.sessions.insert(session.clone(), json!({ "kind": "bot", "directory": folder, "title": name, "created": now, "updated": now, "bot": bot }));
                // (Chief's is told below, once he has one.)
                if session != bots::CHIEF {
                    self.models.insert(session.clone(), json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
                }
                self.messages.insert(session.clone(), bots::conversation(&session, now).unwrap_or_default());
                changed = true;
            }
        }
        if let Some(model) = chiefs {
            self.models.insert(bots::CHIEF.into(), model);
        }
        if changed {
            self.list_changed();
        }
    }

    /// What's said under what's sent to Chief while nothing answers him; none for any other
    /// conversation, and once something does.
    fn chief_waits(&self, session: &str) -> Option<Option<String>> {
        self.bots.primary.as_ref().filter(|_| session == bots::CHIEF)?.waits()
    }

    /// `session`'s queue, as a box says it: what waits (the draft Edit puts back is the stand-in's
    /// own), why, and what it says of those that haven't left.
    fn queue_said(&self, session: &str) -> Value {
        let steers = !self.reads_at_the_end.contains(session);
        let waits = self.chief_waits(session);
        let items: Vec<Value> = self.queues.get(session).into_iter().flatten().map(|item| {
            let mut item = item.clone();
            if let Some(item) = item.as_object_mut() {
                item.remove("draft");
            }
            if item["attachments"].is_null() {
                let files = item["files"].as_array().into_iter().flatten().filter_map(Value::as_str);
                item["attachments"] = Value::Array(files.map(|name| attachment(name, item["words"].as_str().unwrap_or_default())).collect());
            }
            if item["actions"].is_null() {
                let shown = item["shownIn"].clone();
                waiting::item(&mut item, steers);
                if !shown.is_null() { item["shownIn"] = shown; }
            }
            if let Some(line) = &waits {
                waiting::for_a_model(&mut item, line.as_deref());
            }
            item
        }).collect();
        let mut said = json!({ "paused": self.paused.contains(session), "held": [], "items": items });
        if let Some(line) = self.queue_lines.get(session) {
            said["line"] = json!(line);
        }
        if let Some(bar) = self.queue_bars.get(session) {
            said["bar"] = bar.clone();
        }
        if let Some(limit) = self.queue_limits.get(session) {
            said["limit"] = limit.clone();
        }
        if let Some(waits) = self.queue_waits.get(session) {
            said["waitsForYou"] = waits.clone();
        }
        if said["bar"].is_null() { waiting::bar(&mut said, false, steers); }
        if let Some(line) = self.delivery_line(session) {
            said["deliveryLine"] = json!(line);
        }
        self.hold_for_sign_in(session, &mut said);
        said
    }

    /// What the queue says of its messages that haven't left (their `deliveryLine`), as a box
    /// sums them up: the first one's words.
    fn delivery_line(&self, session: &str) -> Option<String> {
        self.queues.get(session)?.iter().find_map(|item| item["deliveryLine"].as_str().map(str::to_owned))
    }

    fn wake_schedule(&self, session: &str) -> Value {
        let mut schedule = self.wakes.get(session).cloned().unwrap_or_else(|| json!({ "wakes": [], "watches": [], "paused": false }));
        // (Each with the note the agent left, and a watch with what it checks, where a test gives
        // only its summary.)
        for kind in ["wakes", "watches"] {
            for entry in schedule[kind].as_array_mut().into_iter().flatten() {
                if !entry["note"].is_string() {
                    entry["note"] = entry["summary"].as_str().map_or(json!(""), |summary| json!(summary));
                }
                if kind == "watches" && !entry["check"].is_string() {
                    entry["check"] = json!("gh run list --limit 1");
                }
            }
        }
        schedule
    }

    /// A conversation's outputs, as `kuvo/setup/outputs` lists them.
    fn outputs_of(&self, session: &str, pictures: bool, before: Option<&str>) -> Value {
        let mut artifacts = self.outputs.get(session).cloned().unwrap_or_default();
        let is_picture = |a: &Value| a["kind"] == "image" || a["name"].as_str().is_some_and(crate::image_viewer::is_image_path);
        // (A box that pages says how many match in all, and how many are pictures, before it
        // pages: `total`, `imageTotal`; one that doesn't says neither.)
        let images = artifacts.iter().filter(|a| is_picture(a)).count();
        let total = if pictures { images } else { artifacts.len() };
        if pictures {
            artifacts.retain(|a| is_picture(a));
        }
        let next = if self.output_kind_filter {
            let start = before.and_then(|offset| offset.parse::<usize>().ok()).unwrap_or(0).min(artifacts.len());
            artifacts.drain(..start);
            if artifacts.len() > 200 {
                artifacts.truncate(200);
                Some((start + 200).to_string())
            } else { None }
        } else { None };
        let mut page = json!({ "artifacts": artifacts, "next": next });
        if self.output_kind_filter {
            page["total"] = json!(total);
            page["imageTotal"] = json!(images);
        }
        if let Some(computers) = self.output_computers.get(session) {
            page["computers"] = computers.clone();
        }
        page
    }

    fn ask_list(&self, session: &str) -> Value {
        let mut asks = self.asks.get(session).cloned().unwrap_or_default();
        let count = asks.len();
        for (index, ask) in asks.iter_mut().enumerate() {
            if count > 1 && ask.get("of").is_none() {
                ask["of"] = json!(format!("{} of {count}", index + 1));
            }
            if let Some(questions) = ask.get_mut("questions").and_then(Value::as_array_mut).filter(|all| all.len() > 1) {
                let total = questions.len();
                for (ix, question) in questions.iter_mut().enumerate() {
                    if question.get("of").is_none() {
                        question["of"] = json!(format!("Question {} of {total}", ix + 1));
                    }
                }
            }
        }
        let mut said = json!({ "asks": asks });
        if let Some(undos) = self.undos.get(session).filter(|undos| !undos.is_empty()) { said["undos"] = json!(undos); }
        said
    }

    /// A conversation's asks, queue, or wake-ups, as its follower reads them.
    fn followed(&self, session: &str, what: Followed) -> String {
        match what {
            Followed::BotImport => self.bot_import.run_event_frame(),
            Followed::ProjectStarts => {
                let mut value = self.project_starts.get(session).cloned().unwrap_or_else(|| json!({
                    "folder":session, "agents":[], "entries":[], "asks":false, "held":false, "followsFurther":false
                }));
                let entries = value.as_object_mut().unwrap().remove("entries").unwrap();
                value["changed"] = entries;
                value["gone"] = json!([]);
                value
            }
            Followed::ProjectChoices => json!({"changed":[], "gone":[]}),
            Followed::Wakes => self.wake_schedule(session),
            Followed::Outputs => self.outputs_of(session, false, None),
            Followed::OutputPictures => self.outputs_of(session, true, None),
            Followed::Asks => self.ask_list(session),
            Followed::Queue => self.queue_said(session),
            Followed::Suggestion => self.suggestions.get(session).map_or_else(|| json!({}), |(id, text)| json!({ "suggestion": { "id": id, "text": text } })),
        }
        .to_string()
    }

    /// Those following `session`'s asks or queue hear it as it is now.
    fn told(&mut self, session: &str, what: Followed) {
        let line = self.followed(session, what);
        self.followers.retain(|_, (followed, which, sender)| followed != session || *which != what || sender.send(line.clone()).is_ok());
    }

    /// Those following a folder in `root` hear its changed files as they are now.
    fn git_changed(&mut self, root: &str) {
        let Some(git) = self.git.as_ref() else { return };
        let lines: Vec<(u64, String)> = self
            .git_followers
            .iter()
            .filter(|(_, (directory, _))| git.repo_of(directory) == Some(root))
            .map(|(id, (directory, _))| (*id, git.files(directory).to_string()))
            .collect();
        for (id, line) in lines {
            if let Some((_, sender)) = self.git_followers.get(&id)
                && sender.send(line).is_err()
            {
                self.git_followers.remove(&id);
            }
        }
    }

    fn group_chat_summary(&mut self, id: &str) -> Option<&mut Value> {
        let open = self.live_group_chat.as_mut().map(|chat| &mut chat["summary"]);
        self.group_chat_rows.iter_mut().chain(open).find(|row| row["groupChat"]["id"] == id)
    }

    fn has_group_chats(&self) -> bool {
        self.live_group_chat.is_some() || !self.group_chat_rows.is_empty()
    }

    /// `main`'s side chats as its box lists them: the latest first, each titled ("Side chat"
    /// until it has one) and at work or not.
    fn side_chats(&self, main: &str) -> Vec<Value> {
        let mut sides: Vec<(&String, &Value)> = self.sessions.iter().filter(|(_, facts)| facts["sideOf"].as_str() == Some(main)).collect();
        sides.sort_by(|(a, one), (b, other)| other["updated"].as_f64().unwrap_or(0.).total_cmp(&one["updated"].as_f64().unwrap_or(0.)).then_with(|| a.cmp(b)));
        sides
            .into_iter()
            .map(|(id, facts)| {
                let title = facts["title"].as_str().filter(|title| !title.is_empty()).unwrap_or("Side chat");
                json!({ "session": id, "title": title, "created": facts["created"].as_f64().unwrap_or(0.), "running": self.running.contains(id) || facts["running"] == json!(true), "archived": facts["archived"] == json!(true) })
            })
            .collect()
    }

    fn list_changed(&mut self) {
        self.at += 1;
        let line = self.line(true).to_string();
        self.lists.retain(|_, sender| sender.send(line.clone()).is_ok());
        // What waits on you may have changed with it.
        if let Some((200, waiting)) = self.area("GET", "kuvo/waiting") {
            let line = waiting.to_string();
            self.waits.retain(|_, sender| sender.send(line.clone()).is_ok());
        }
    }

    fn emit(&mut self, kind: &str, data: Value) {
        let event = json!({ "id": format!("evt_{}", self.next), "type": kind, "created": now_ms(), "data": data }).to_string();
        self.next += 1;
        self.events.retain(|_, sender| sender.send(event.clone()).is_ok());
    }

    fn id(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}_{:06}", self.next)
    }

    fn is_conversation(facts: &Value) -> bool {
        matches!(facts["kind"].as_str(), Some("project" | "chat"))
    }

    /// A person wrote in `session`: archived, it's back in the lists.
    fn bring_back(&mut self, session: &str) {
        if self.engine_archived.contains(session) {
            return;
        }
        let came = self.sessions.get_mut(session).and_then(Value::as_object_mut).is_some_and(|facts| facts.remove("archived").is_some());
        if came {
            self.list_changed();
        }
    }

    fn is_subagent(facts: &Value) -> bool {
        facts["kind"] == json!("subagent") || facts["parent"].is_string()
    }

    fn worktree_delete_sentence(&self, excluding: &[&str]) -> &'static str {
        let mut has_uncommitted_worktree = false;
        let mut has_clean_worktree = false;
        let mut has_kept = false;
        for id in excluding {
            let Some(facts) = self.sessions.get(*id) else { continue };
            let Some(dir) = facts["directory"].as_str() else { continue };
            if self.kept_worktree_changes.contains(dir) {
                let other_kept = self.sessions.iter().any(|(other_id, other)| {
                    !excluding.contains(&other_id.as_str())
                        && Self::is_conversation(other)
                        && other["directory"] == json!(dir)
                });
                if !other_kept {
                    has_kept = true;
                }
            }
            if let Some(repo) = self.git.as_ref().and_then(|git| git.repos.get(dir))
                && repo.into.is_some()
            {
                let other_active = self.sessions.iter().any(|(other_id, other)| {
                    !excluding.contains(&other_id.as_str())
                        && Self::is_conversation(other)
                        && other["archived"] != json!(true)
                        && other["directory"] == json!(dir)
                });
                if !other_active {
                    let working_here = self.sessions.iter().any(|(other_id, other)| {
                        Self::is_conversation(other)
                            && other["directory"] == json!(dir)
                            && self.running.contains(other_id)
                    });
                    if !repo.files.is_empty() || repo.staged_elsewhere > 0 || repo.underway.is_some() || working_here {
                        has_uncommitted_worktree = true;
                    } else {
                        has_clean_worktree = true;
                    }
                }
            }
        }
        if has_uncommitted_worktree {
            "Its worktree and changes that weren’t committed are deleted too."
        } else if has_clean_worktree {
            "Its worktree is deleted too."
        } else if has_kept {
            "The changes kept to restore its worktree are deleted too."
        } else {
            "This can’t be undone."
        }
    }

    fn delete_confirm_for(&self, session: &str, facts: &Value) -> Value {
        let title = facts["title"]
            .as_str()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("New Session");
        let message = self.worktree_delete_sentence(&[session]);
        json!({
            "title": format!("Delete “{title}”?"),
            "message": message,
            "label": "Delete"
        })
    }

    /// What Remove Project asks of the one at `directory` (`kept`: why its folder can't be deleted).
    fn removal_said(&self, directory: &str, kept: Option<&str>) -> Value {
        let computer = self.name();
        let name = self.projects.get(directory).and_then(|project| project["name"].as_str())
            .unwrap_or_else(|| directory.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(directory));
        let body = match kept {
            Some(why) => format!("Its sessions are archived. {why}"),
            None => format!("Its sessions are archived. The folder {directory} on {computer} and its files stay on disk."),
        };
        let mut said = json!({
            "computer": computer,
            "confirm": { "title": format!("Remove {name} on {computer}?"), "body": body, "button": "Remove" },
        });
        if kept.is_none() {
            said["deleteFolder"] = json!({
                "directory": directory,
                "label": "Also delete the source folder",
                "button": "Remove and Delete Folder",
                "body": format!("Its sessions are archived. The source folder {directory} on {computer} and its files are moved to the Trash."),
                "can": true,
            });
        }
        said
    }

    fn session_actions_response(&self, session: &str) -> (u16, Value) {
        let Some(facts) = self.sessions.get(session) else {
            return (404, json!({ "message": "There’s no such session." }));
        };
        if Self::is_subagent(facts) {
            return (409, json!({ "message": "Subagent sessions change with their parent session." }));
        }
        // As the box words its menu (`kuvo_protocol::session_menu`): into a project where it's a chat
        // of its own, not held, of an agent that can move one (a coding agent's keeps its folder).
        let standing = kuvo_protocol::session_menu::Standing {
            archived: facts["archived"] == json!(true),
            archived_by_engine: self.engine_archived.contains(session),
            pinned: facts["pinned"] == json!(true),
            can_move: facts["kind"] == json!("chat") && !self.held_sessions.contains_key(session) && !self.agent_sessions.contains(session),
        };
        let actions = kuvo_protocol::session_menu::actions(standing, self.delete_confirm_for(session, facts));
        let sides: serde_json::Map<_, _> = self.sessions.iter()
            .filter(|(_, row)| row["sideOf"].as_str() == Some(session))
            .map(|(id, _)| (id.clone(), Value::Null)).collect();
        let mut seen = json!({"used": facts["updated"], "sides": sides});
        if let Some(queue) = self.queues.get(session).filter(|queue| !queue.is_empty()) {
            seen["waiting"] = json!(queue.len());
        }
        let mut body = json!({ "session": session, "actions": actions, "seen": seen });
        if let Some(held) = self.held_sessions.get(session) {
            body["held"] = json!(held);
        }
        (200, body)
    }
}

/// A followed answer read as it comes: each string sent is a piece of it; it ends once its sender's
/// gone (the stand-in let it go, or what followed it closed it).
pub(crate) struct Pieces {
    receiver: Receiver<String>,
    piece: Vec<u8>,
    at: usize,
    sse: bool,
}

#[cfg(test)]
impl Pieces {
    /// A followed route's lines, as they come.
    pub(crate) fn lines(receiver: Receiver<String>) -> Pieces {
        Pieces { receiver, piece: Vec::new(), at: 0, sse: false }
    }
}

impl Read for Pieces {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl BufRead for Pieces {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.at >= self.piece.len() {
            match self.receiver.recv() {
                Ok(next) => {
                    self.piece = if self.sse { format!("data: {next}\n\n") } else { format!("{next}\n") }.into_bytes();
                    self.at = 0;
                }
                Err(_) => return Ok(&[]),
            }
        }
        Ok(&self.piece[self.at..])
    }

    fn consume(&mut self, count: usize) {
        self.at += count;
    }
}

/// Mark whole groups before slicing out a page. Explicit fixtures can supply their own words.
pub(crate) fn word_messages(rows: &mut Vec<Value>) {
    let mut page = json!({ "data": std::mem::take(rows) });
    let mut overrides = Vec::new();
    for (n, row) in page["data"].as_array_mut().unwrap().iter_mut().enumerate() {
        for key in ["line", "tone", "metadata"] {
            if let Some(value) = row.get(key) && (key != "metadata" || ["stepGroups", "limit", "stopped"].iter().any(|k| !value["kuvo"][*k].is_null())) {
                overrides.push((n, key, value.clone()));
            }
        }
        if row["type"] == "user" && row["attachments"].is_null() {
            let parts = &row["metadata"]["kuvo"]["parts"];
            let words = parts["words"].as_str().or_else(|| row["text"].as_str()).unwrap_or_default();
            let files = row["files"].as_array().into_iter().flatten().enumerate().map(|(n, file)| {
                let name = file["name"].as_str().unwrap_or("Attachment");
                let mut said = attachment(name, words);
                said["file"] = json!(n);
                said
            });
            let paths = parts["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|path| {
                let mut said = attachment(path.rsplit('/').next().unwrap_or(path), words);
                said["path"] = json!(path);
                said["uri"] = json!(kuvo_box::pictures::file_uri(path));
                said
            });
            let mut said: Vec<_> = files.chain(paths).collect();
            said.sort_by_key(|file| file["written"]["start"].as_u64().unwrap_or(u64::MAX));
            row["attachments"] = Value::Array(said);
        }
    }
    kuvo_box::queue::word_turns(&mut page);
    *rows = std::mem::take(page["data"].as_array_mut().unwrap());
    for (n, key, value) in overrides {
        rows[n][key] = value;
    }
}

fn attachment(name: &str, words: &str) -> Value {
    let tile = tile_said(name, &[], &[]);
    let mut said = json!({ "name": name, "kind": tile["kind"], "kindLabel": tile["kindLabel"], "uri": null });
    if let Some(start) = words.find(&format!("[{name}]")) {
        said["written"] = json!({ "start": start, "end": start + name.len() + 2 });
    }
    said
}

fn send_request(session: &str, draft: &Value) -> Request {
    let mut message = draft["message"].clone();
    message["id"] = draft["id"].clone();
    message["words"] = draft.get("quotedText").unwrap_or(&draft["text"]).clone();
    Request::post(format!("kuvo/sessions/{session}/send"), message)
}

/// What a queue's messages say of where they are, the first that says it.
fn items_line(items: &Value) -> Option<String> {
    items.as_array()?.iter().find_map(|item| item["deliveryLine"].as_str().map(str::to_owned))
}

fn answer(status: u16, body: Value) -> Result<Response> {
    Ok(Response { status, content_type: Some("application/json".into()), body: body.to_string().into_bytes() })
}

/// An attachment's tile, as a box with `file.preview` says it (`kuvo/file/info?preview=1`): its
/// kind and the words under its name by its extension, a text's first lines, a sheet's cells, a
/// picture's preview address, and the name it's written as past `taken`.
fn tile_said(file: &str, bytes: &[u8], taken: &[String]) -> Value {
    let name = file.rsplit('/').next().unwrap_or(file);
    let extension = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    let (kind, mime) = kuvo_box::shown_files::guess_type(file);
    let (kind, label, language): (&str, String, Option<&str>) = match extension.as_str() {
        "png" | "gif" | "bmp" | "svg" | "heic" => ("picture", extension.to_uppercase(), None),
        "jpg" | "jpeg" => ("picture", "JPEG".into(), None),
        "webp" => ("picture", "WebP".into(), None),
        "pdf" => ("pdf", "PDF".into(), None),
        "md" => ("markdown", "Markdown".into(), None),
        "csv" | "tsv" | "xlsx" => ("sheet", "Sheet".into(), None),
        "zip" | "dmg" | "tar" | "gz" => ("archive", extension.to_uppercase(), None),
        "rs" => ("code", "Rust".into(), Some("rust")),
        "ts" | "tsx" => ("code", "TypeScript".into(), Some("typescript")),
        "py" => ("code", "Python".into(), Some("python")),
        "json" => ("code", "JSON".into(), Some("json")),
        "log" => ("text", "Log".into(), None),
        _ if kind == kuvo_box::shown_files::FileKind::Text || extension == "txt" => ("text", "Text".into(), None),
        "" => ("other", "File".into(), None),
        _ => ("other", extension.to_uppercase(), None),
    };
    let text = std::str::from_utf8(&bytes[..bytes.len().min(64 * 1024)]).ok();
    let lines = matches!(kind, "text" | "code" | "markdown").then_some(text).flatten()
        .map(|text| text.lines().take(8).map(|line| line.replace('\t', "    ").chars().take(80).collect::<String>()).collect::<Vec<_>>());
    let cells = (kind == "sheet" && extension != "xlsx").then_some(text).flatten()
        .map(|text| text.lines().take(4).map(|row| row.split([',', '\t']).take(4).map(|cell| cell.trim_matches('"').chars().take(24).collect::<String>()).collect::<Vec<_>>()).collect::<Vec<_>>());
    let picture = (kind == "picture").then(|| format!("kuvo/file/preview?uri={}&w=176&h=120", kuvo_box::paths::query_value(&kuvo_box::pictures::file_uri(file))));
    let pages = (kind == "pdf").then(|| { let text = String::from_utf8_lossy(bytes); text.match_indices("/Type /Page").filter(|(at, found)| !text[at + found.len()..].starts_with('s')).count().max(1) });
    let mut preview = serde_json::Map::new();
    if let Some(picture) = picture { preview.insert("picture".into(), json!(picture)); }
    if let Some(lines) = lines { preview.insert("lines".into(), json!(lines)); }
    if let Some(language) = language { preview.insert("language".into(), json!(language)); }
    if let Some(cells) = cells { preview.insert("cells".into(), json!(cells)); }
    let mut said = json!({ "exists": true, "name": name, "size": bytes.len(), "kind": kind, "mime": mime, "kindLabel": label, "reference": kuvo_box::attachments::reference_without_box(name, taken) });
    if !preview.is_empty() { said["preview"] = Value::Object(preview); }
    if let Some(pages) = pages { said["pages"] = json!(pages); }
    said
}

fn query<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

/// What a query gives for `name`, a line each where it's there more than once.
fn queries(path: &str, name: &str) -> Option<String> {
    let given = path.split_once('?')?.1.split('&').filter_map(|pair| pair.strip_prefix(name)?.strip_prefix('=')).map(decoded);
    given.reduce(|all, one| format!("{all}\n{one}"))
}

/// A whole folder, as a box takes one: `/…`, or a Windows computer's (`C:\…`, `C:/…`, `\\server\…`).
fn whole_folder(directory: &str) -> bool {
    let bytes = directory.as_bytes();
    directory.starts_with('/') || directory.starts_with("\\\\") || bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/')
}

fn decoded(value: &str) -> String {
    percent_decode(value)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(byte) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The models offered here, and their efforts.
fn models() -> Vec<(Value, Vec<&'static str>)> {
    vec![
        (json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "name": "Claude Opus 5.5" }), vec!["low", "medium", "high", "max"]),
        (json!({ "providerID": "anthropic", "id": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5" }), vec!["low", "medium", "high"]),
        (json!({ "providerID": "openai", "id": "gpt-6", "name": "GPT-6" }), vec!["low", "medium", "high", "xhigh"]),
        (json!({ "providerID": "google", "id": "gemini-3-pro", "name": "Gemini 3 Pro" }), vec![]),
    ]
}

/// The providers' names, as the box names them.
const PROVIDERS: &[(&str, &str)] = &[("anthropic", "Anthropic"), ("openai", "OpenAI"), ("google", "Google"), ("opencode", "OpenCode Zen"), ("openrouter", "OpenRouter"), ("deepseek", "DeepSeek"), ("mistral", "Mistral"), ("groq", "Groq"), ("claude-code", "Claude Code")];

/// `count` more models, spread over other providers (made up).
fn more_models(count: usize) -> Vec<(Value, Vec<&'static str>)> {
    let providers = [("openrouter", "OpenRouter"), ("deepseek", "DeepSeek"), ("mistral", "Mistral"), ("groq", "Groq")];
    (0..count)
        .map(|ix| {
            let (provider, maker) = providers[ix % providers.len()];
            (json!({ "providerID": provider, "id": format!("model-{ix}"), "name": format!("{maker} Model {ix}") }), vec![])
        })
        .collect()
}

/// Claude Code's models, as each account lists them.
const CLAUDE_MODELS: &[(&str, &str)] = &[("sonnet", "Sonnet 5.5"), ("fable", "Fable 5.2"), ("opus", "Opus 5.5"), ("haiku", "Haiku 5.5")];

/// Each Claude Code account's provider, and the provider as the box says it (`models.offered.accounts`).
fn claude_accounts(accounts: &[(String, Option<String>)]) -> Vec<(String, Value)> {
    accounts
        .iter()
        .enumerate()
        .map(|(ix, (name, plan))| {
            let (provider, id) = if ix == 0 { ("claude-code".to_owned(), "default".to_owned()) } else { (format!("claude-code@account{ix}"), format!("account{ix}")) };
            // (Named whole, as the box names them: its agent, its plan as read now, and whose: a
            // login, or the label you gave one you added.)
            let whole = format!("Claude Code · {} · {name}", plan.as_deref().unwrap_or("Plan not checked"));
            let short = whole.split_once(" · ").map_or(whole.as_str(), |(_, short)| short);
            let mut account = json!({ "agent": "claude", "id": id, "agentName": "Claude Code", "name": whole, "shortName": short });
            if let Some(plan) = plan {
                account["plan"] = json!(plan);
            }
            let mut said = json!({ "id": provider, "name": whole, "account": account });
            if ix > 0 && !name.contains('@') {
                said["label"] = json!(name);
            }
            (provider.clone(), said)
        })
        .collect()
}

/// Codex's models, as its app-server lists them (made up), the first six with Fast.
fn codex_models() -> Vec<(Value, Vec<&'static str>)> {
    let names = [("gpt-6.2-sol", "GPT-6.2-Sol"), ("gpt-6.2-astra", "GPT-6.2-Astra"), ("gpt-6.1-terra", "GPT-6.1 Terra"), ("gpt-6.1-sol", "GPT-6.1-Sol"), ("gpt-6-astra", "GPT-6-Astra"), ("gpt-6-luna", "GPT-6-Luna"), ("gpt-6-mini", "GPT-6-Mini"), ("gpt-5.5-codex", "GPT-5.5 Codex"), ("gpt-5.5", "GPT-5.5")];
    names
        .iter()
        .enumerate()
        .map(|(ix, (id, name))| {
            let mut model = json!({ "providerID": "codex-cli", "id": id, "name": name });
            if ix < 6 {
                model["speeds"] = json!([{ "id": "priority", "name": "Fast", "description": "1.5x speed" }]);
            }
            (model, vec!["low", "medium", "high", "xhigh", "max"])
        })
        .collect()
}

/// Grok Build's models, as its SDK lists them (made up).
fn grok_build_models() -> Vec<(Value, Vec<&'static str>)> {
    let names = [("composer-2.5", "Composer 2.5"), ("grok-5", "Grok 5"), ("grok-5-fast", "Grok 5 Fast")];
    names.iter().map(|(id, name)| (json!({ "providerID": "cursor", "id": id, "name": name }), vec!["low", "medium", "high"])).collect()
}

/// The coding agents' models, as their bridge lists them.
fn agents_models() -> Vec<(Value, Vec<&'static str>)> {
    vec![(json!({ "providerID": "claude-code", "id": "opus", "name": "Claude Code · Opus", "aliases": ["default"] }), vec!["low", "medium", "high"])]
}

fn model_name(model: &Value) -> Option<String> {
    models().into_iter().chain([bots::chiefs_model()]).chain(agents_models()).chain(first_run::free_models()).find(|(each, _)| each["providerID"] == model["providerID"] && each["id"] == model["id"]).and_then(|(each, _)| each["name"].as_str().map(str::to_owned))
}

impl StandIn {
    /// Set the folder's next full snapshot. A change made on disk can precede its notification.
    /// A computer that refuses to say anything of a project, as one up to 0.8.0-beta.105 does on Windows.
    pub fn refuses_project_starts(&self) {
        self.state().projects_closed = true;
    }

    pub fn project_starts(&self, project: Value, refuse: Option<u16>) {
        let mut state = self.state();
        state.project_starts.insert(project["folder"].as_str().unwrap().to_owned(), project);
        state.project_refusal = refuse;
    }

    fn route(&self, request: &Request) -> Result<Response> {
        let path = request.path.as_str();
        let route = request.route();
        let method = request.method.as_str();
        let mut state = self.state();
        state.seen.push(Seen { method: method.into(), path: path.into(), body: request.body.clone() });
        let segments: Vec<&str> = route.split('/').collect();
        if let Some(host) = route.strip_prefix("kuvo/browser/icons/") {
            return match state.browser.icons.get(host) {
                Some(png) => Ok(Response { status: 200, content_type: Some("image/png".into()), body: png.clone() }),
                None => answer(404, json!({"message":"No icon"})),
            };
        }
        if route == "kuvo/project-starts" && method == "POST" {
            if let Some(status) = state.project_refusal.take() {
                return answer(status, json!({"message":"Couldn’t save your answer."}));
            }
            let body = request.body.as_ref().unwrap();
            let folder = body["folder"].as_str().unwrap();
            let Some(mut now) = state.project_starts.get(folder).cloned() else {
                return answer(404, json!({"message":"That folder is gone."}));
            };
            for reply in body["answers"].as_array().unwrap() {
                let Some(entry) = now["entries"].as_array_mut().unwrap().iter_mut().find(|e| e["digest"] == reply["digest"]) else {
                    return answer(409, json!({"message":"The project changed."}));
                };
                entry["state"] = reply["answer"].clone();
                entry["new"] = false.into();
            }
            now["asks"] = now["entries"].as_array().unwrap().iter().any(|e| e["state"] == "undecided" && e["asks"] == true).into();
            now["held"] = now["entries"].as_array().unwrap().iter().any(|e| e["state"] != "yes" && e["asks"] == true).into();
            state.project_starts.insert(folder.to_owned(), now.clone());
            state.told(folder, Followed::ProjectStarts);
            return answer(200, now);
        }
        if route == "kuvo/removal" && let Some(sheet) = state.removal.clone() {
            return match method {
                "POST" => {
                    let body = request.body.clone().unwrap_or(Value::Null);
                    let dirty = sheet["uncommitted"].as_array().map_or(0, Vec::len);
                    if body["choice"] == "all" && dirty > 0 && body["discard"] != json!(dirty) {
                        return answer(409, json!({ "message": format!("{} first: uncommitted changes would be lost.", sheet["discard"].as_str().unwrap_or_default()) }));
                    }
                    state.removal_asked = Some(body);
                    let name = sheet["computer"].as_str().unwrap_or_default();
                    answer(202, json!({ "state": "removing", "title": format!("Removing Kuvo from {name}…"), "line": format!("{name} leaves your setup first. Then Kuvo stops on {name} and its files go as you chose.") }))
                }
                _ => {
                    let mut sheet = sheet;
                    if state.removal_asked.is_some() {
                        sheet["state"] = json!("removing");
                    }
                    answer(200, sheet)
                }
            };
        }
        if route.starts_with("api/pty") {
            let directory = request.headers.iter().find(|(name, _)| name == "x-opencode-directory").map(|(_, value)| decoded(value));
            if let Some((status, value)) = state.terminals.answer(method, route, request.body.as_ref(), directory) {
                return answer(status, value);
            }
        }
        if let Some((status, value)) = sleeping::answer(&mut state, request).or_else(|| trips::answer(&mut state, request)).or_else(|| moves::answer(&mut state, request)) {
            return answer(status, value);
        }
        if (method, route) == ("GET", "kuvo/computers/stale") {
            // (The Marketplace's made-up computers among them, where it has some: those away as away.)
            let made = state.made.unwrap_or_else(now_ms);
            let more: Vec<Value> = state.marketplace.fleet_computers().unwrap_or_default().into_iter().filter(|pc| pc["here"] != json!(true))
                .map(|pc| json!({ "key": pc["key"], "name": pc["name"], "reach": if pc["available"] == json!(false) { "away" } else { "connected" }, "lastSeen": made - 26. * 3_600_000. }))
                .collect();
            let (status, value) = areas::stale(&state.areas, more, made, &|name| query(path, name).map(decoded));
            return answer(status, value);
        }
        if (method, route) == ("POST", "kuvo/vault/items") {
            let body = request.body.clone().unwrap_or(Value::Null);
            let name = body["name"].as_str().unwrap_or_default().to_owned();
            if name.is_empty() {
                return answer(400, json!({ "message": "Give it a name." }));
            }
            if let Some((status, why)) = &state.vault_refuses {
                return answer(*status, json!({ "message": why }));
            }
            if state.vault_main_older && body.get("who").is_some() {
                return answer(409, json!({ "message": "Desk can take who may use it as it’s added once Kuvo updates, which it does by itself. Add it now without choosing, then choose who may use it." }));
            }
            let kind = body["kind"].as_str().unwrap_or("key").to_owned();
            if kind == "key" {
                state.bot_import.set_done(&format!("key:{name}"));
            }
            let now = state.made.unwrap_or_else(now_ms) as u64;
            return answer(200, json!({
                "item": {
                    "id": format!("v_{}", name.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).take(10).collect::<String>()),
                    "kind": kind,
                    "name": name,
                    "sites": [],
                    "fields": ["value"],
                    "created": now,
                    "changed": now,
                }
            }));
        }
        if route.starts_with("kuvo/bot-import/") || route == "kuvo/marketplace/skills/kuvo-export" {
            let body = request.body.clone().unwrap_or(Value::Null);
            if let Some(((status, value), made)) = state.bot_import.answer(method, path, &body) {
                if !made.is_empty() {
                    let now = state.made.unwrap_or_else(now_ms);
                    for (id, name, look, job) in made {
                        state.bots.bots.push(bot_import::made_bot(&id, &name, look, &job, now));
                    }
                    state.sync_bots();
                }
                return answer(status, value);
            }
        }
        // The coding agents' bridge not running: what needs it answers with their state.
        if let Some((status, value)) = state.settings.agents_away_answer(method, route, &|name| query(path, name).map(decoded)) {
            return answer(status, value);
        }
        {
            let (body, made) = (request.body.clone().unwrap_or(Value::Null), state.made.unwrap_or_else(now_ms));
            // Your setup, where the stand-in is in one with others.
            if (method, route) == ("GET", "kuvo/setup")
                && !state.first_run.setup_fails
                && let Some(((status, value), _)) = areas::setup(&mut state.areas, method, route)
            {
                return answer(status, value);
            }
            // What to do first, for the agents signed in now and those on their way.
            if !state.older && (method, route) == ("GET", "kuvo/first-jobs") {
                let Some(found) = state.first_run.jobs else { return answer(503, json!({ "message": "Kuvo on this computer isn’t answering." })) };
                let agents = state.settings.coding_agents().unwrap_or_default();
                return answer(200, first_jobs::answer(found, &agents, &state.settings.agents_coming(), made));
            }
            // (A folder its git lists is git's to answer, with its files; the home's are these.)
            let gits = route == "kuvo/folders" && query(path, "path").map(decoded).is_some_and(|folder| state.git.as_ref().is_some_and(|git| git.folders.contains_key(&folder)));
            if !state.older
                && !gits
                && let Some((status, value)) = state.first_run.answer(method, route, &|name| query(path, name).map(decoded), &body, made)
            {
                return answer(status, value);
            }
            if let Some((status, value)) = state.permissions.answer(method, route, &body) {
                return answer(status, value);
            }
        }
        {
            let now = state.made.unwrap_or_else(now_ms);
            let body = request.body.clone().unwrap_or(Value::Null);
            let state = &mut *state;
            state.panel.now = now;
            if let Some((status, value)) = state.panel.answer(method, route, |name| query(path, name).map(decoded), &body, &state.work_bars, state.git.as_ref()) {
                return answer(status, value);
            }
        }
        // A file's text: one it's given, else its project's (where it keeps one), as a box reads it.
        if (method, route) == ("GET", "kuvo/file/text") {
            use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
            let file = query(path, "path64").and_then(|path| URL_SAFE_NO_PAD.decode(path).ok()).and_then(|bytes| String::from_utf8(bytes).ok()).unwrap_or_else(|| {
                percent_decode(query(path, "uri").map(decoded).unwrap_or_default().trim_start_matches("file://"))
            });
            let said = state.files.get(&file).map(|bytes| match std::str::from_utf8(bytes) {
                Ok(text) if !bytes.contains(&0) => json!({ "text": true, "encoding": "utf-8", "content": text }),
                _ => json!({ "text": false }),
            }).or_else(|| state.git.as_ref().and_then(|git| git.text(&file)));
            let max = query(path, "max").and_then(|max| max.parse::<usize>().ok());
            return match said {
                Some(said) if said["content"].as_str().is_some_and(|text| max.is_some_and(|max| text.len() > max)) => answer(413, json!({ "message": "File is too big." })),
                Some(said) => answer(200, said),
                None => answer(404, json!({ "message": "That file isn’t there anymore.", "reason": "fileNotFound" })),
            };
        }
        if let Some(git) = state.git.as_mut() {
            let body = request.body.clone().unwrap_or(Value::Null);
            if let Some((status, value, changed)) = git.answer(method, route, |name| query(path, name).map(decoded), &body) {
                if let Some(root) = changed {
                    state.git_changed(&root);
                }
                return answer(status, value);
            }
        }
        // A folder no fixture has, refused as a box refuses one that isn't there: by its full path.
        if (method, route) == ("GET", "kuvo/folders") {
            let asked = query(path, "path").map(decoded).unwrap_or_default();
            let folder = match asked.strip_prefix('~') { Some(rest) => format!("{HOME}{rest}"), None => asked };
            return answer(404, json!({ "message": format!("There's no folder {} here.", folder.trim_end_matches('/')), "reason": "No such folder" }));
        }
        // (The setup's Outputs: here, the one computer's; `kuvo/artifacts` is a box's own.)
        if method == "GET" && matches!(route, "kuvo/setup/outputs" | "kuvo/artifacts") {
            let session = query(path, "session").map(decoded).unwrap_or_default();
            return answer(200, state.outputs_of(&session, query(path, "kind") == Some("picture"), query(path, "before")));
        }
        if method == "GET" && let Some(bytes) = state.output_bytes.get(route) {
            // (None kept: it's gone, and its last copy after it.)
            if bytes.is_empty() {
                return answer(410, json!({ "message": "This file was deleted. Kuvo keeps a deleted file’s last copy for 30 days, then clears it." }));
            }
            return Ok(Response { status: 200, content_type: Some("application/octet-stream".into()), body: bytes.clone() });
        }
        // An attachment's tile, as a box with `file.preview` says it (read from this computer's
        // disk where the stand-in keeps no such file), and its preview's picture.
        if method == "GET" && (route == "kuvo/file/preview" || (route == "kuvo/file/info" && query(path, "preview") == Some("1"))) {
            let uri = query(path, "uri").map(decoded).unwrap_or_default();
            let Some(file) = uri.strip_prefix("file://").map(decoded) else { return answer(400, json!({ "message": "That isn’t a file:// address." })) };
            let bytes = state.files.get(&file).cloned().or_else(|| std::fs::read(&file).ok());
            let taken: Vec<String> = path.split_once('?').map(|(_, query)| query.split('&').filter_map(|pair| pair.strip_prefix("taken=")).map(decoded).collect()).unwrap_or_default();
            return match bytes {
                Some(bytes) if route == "kuvo/file/info" => answer(200, tile_said(&file, &bytes, &taken)),
                Some(bytes) if kuvo_box::shown_files::guess_type(&file).0 == kuvo_box::shown_files::FileKind::Picture => Ok(Response { status: 200, content_type: Some(kuvo_box::shown_files::guess_type(&file).1.into()), body: bytes }),
                Some(_) => answer(415, json!({ "message": "This file has no preview." })),
                None if route == "kuvo/file/info" => answer(200, json!({ "exists": false, "name": file.rsplit('/').next().unwrap_or(&file), "size": null, "kind": null, "mime": null })),
                None => answer(404, json!({ "message": "That file isn’t there anymore.", "reason": "fileNotFound" })),
            };
        }
        // A file on its computer, by its address (`kuvo/file` and `kuvo/file/info`).
        if (method, route) == ("GET", "kuvo/file") || route == "kuvo/file/info" {
            let info = route == "kuvo/file/info";
            if method != "GET" { return answer(405, json!({})); }
            let uri = query(path, "uri").map(decoded).unwrap_or_default();
            let Some(file) = uri.strip_prefix("file://").map(decoded) else { return answer(400, json!({ "message": "Give a file:// address." })) };
            let name = file.rsplit('/').next().unwrap_or(&file);
            let (kind, mime) = kuvo_box::shown_files::guess_type(&file);
            return match state.files.get(&file) {
                Some(bytes) if info => answer(200, json!({ "exists": true, "name": name, "size": bytes.len(), "kind": kind, "mime": mime })),
                None if info => answer(200, json!({ "exists": false, "name": name, "size": null, "kind": null, "mime": null })),
                Some(bytes) if query(path, "withMode") == Some("1") => Ok(Response { status: 200, content_type: Some("application/vnd.kuvo.file; executable=0".into()), body: bytes.clone() }),
                Some(bytes) => Ok(Response { status: 200, content_type: Some(mime.into()), body: bytes.clone() }),
                None => answer(404, json!({ "message": "There's no such file.", "reason": "fileNotFound" })),
            };
        }
        let body = request.body.clone().unwrap_or(Value::Null);
        let made = state.made.unwrap_or_else(now_ms);
        if method == "GET" && route.starts_with("kuvo/work-queue/items/")
            && let Some(bytes) = state.files.get(route)
        {
            return Ok(Response { status: 200, content_type: Some("application/octet-stream".into()), body: bytes.clone() });
        }
        if let Some((status, value)) = state.queue.answer(method, path, &body, made) {
            return answer(status, value);
        }
        let made = state.made.unwrap_or_else(now_ms);
        // Using a reset (`limits/reset`): asked, it offers one; confirmed, it's used.
        if (method, route) == ("POST", "kuvo/agents/api/kuvo/limits/reset") {
            let row = body["row"].clone();
            return if body.get("confirm").is_none() {
                answer(200, json!({ "data": { "confirm": "rsc_stand_in", "row": row, "service": "codex", "count": 2, "on": { "key": "here-key", "name": "This Mac", "here": true }, "always": false, "expires": made + 60_000.0 } }))
            } else {
                state.areas.resets_used += 1;
                answer(200, json!({ "data": { "outcome": "reset" } }))
            };
        }
        if (method, route) == ("POST", "kuvo/agents/api/kuvo/limits/refresh") {
            state.areas.usage_refreshes += 1;
        }
        if (method, route) == ("POST", "kuvo/agents/api/kuvo/limits/attention") {
            state.areas.usage_attentions += 1;
        }
        // Pinning an account to its agent's ring (`limits/ring-pin`), as of the pins read.
        if (method, route) == ("PUT", "kuvo/agents/api/kuvo/limits/ring-pin") {
            let agent = body["agent"].as_str().unwrap_or_default().to_owned();
            let row = body["row"].as_str().map(str::to_owned);
            if body["based"] != json!(format!("pins-{}", state.areas.ring_pins_version)) {
                return answer(409, json!({ "message": "The ring changed. Read the usage card and choose again." }));
            }
            let lost = std::mem::take(&mut state.areas.ring_pin_answer_lost);
            let no_answer = || Err(kuvo_box::Error::Unreachable("The connection closed.".into()));
            if state.areas.ring_pin_held {
                let operation = format!("op_ring_pin_{}", state.areas.ring_pin_receipts.len() + 1);
                let receipt = json!({ "operation": operation, "status": "pending", "message": "Saved here. Waiting for the current owner to accept it." });
                state.areas.ring_pins_waiting.push((operation.clone(), agent, row));
                state.areas.ring_pin_receipts.insert(operation, receipt.clone());
                return if lost { no_answer() } else { answer(202, json!({ "data": receipt })) };
            }
            match row {
                Some(row) => state.areas.ring_pins.insert(agent, row),
                None => state.areas.ring_pins.remove(&agent),
            };
            state.areas.ring_pins_version += 1;
            if lost {
                return no_answer();
            }
            let (_, limits) = state.area("GET", "kuvo/agents/api/kuvo/limits").unwrap_or((200, json!({})));
            return answer(200, limits);
        }
        // How a pin that waited went, by its operation.
        if let Some(operation) = route.strip_prefix("kuvo/data/edits/").filter(|id| method == "GET" && *id != "outbox") {
            return match state.areas.ring_pin_receipts.get(operation) {
                Some(receipt) => answer(200, json!({ "receipt": receipt, "recovery": {} })),
                None => answer(404, json!({ "message": "There is no such edit on this computer." })),
            };
        }
        if (method, route) == ("POST", "kuvo/agents/api/kuvo/limits/refresh") && !state.areas.usage_refresh_failed {
            state.areas.usage_refresh_pending = state.areas.usage_refresh_delayed;
            state.areas.usage_refresh_completed = !state.areas.usage_refresh_pending;
        }
        if state.catalog_unavailable && matches!(route, "kuvo/marketplace" | "kuvo/bots/templates") {
            return answer(503, json!({ "message": "The catalog couldn’t be read." }));
        }
        if route.starts_with("kuvo/marketplace") && route != "kuvo/marketplace/skill-chat" {
            let asked = |name: &str| query(path, name).map(decoded);
            let body = request.body.clone().unwrap_or(Value::Null);
            let name = state.name();
            let now = if method == "GET" { made } else { now_ms() };
            let state = &mut *state;
            let route = &route.split('/').map(percent_decode).collect::<Vec<_>>().join("/");
            if let Some((status, kind, bytes)) = state.marketplace.answer(method, route, &asked, &body, &name, &mut state.bots, now) {
                if method == "POST" && route.ends_with("/add") && status == 201 {
                    state.sync_bots();
                }
                return Ok(Response { status, content_type: Some(kind.into()), body: bytes });
            }
        }
        if route.starts_with("kuvo/setup/notices/") {
            let body = request.body.clone().unwrap_or(Value::Null);
            if let Some((status, value)) = state.bell.answer(method, route, &body) {
                return answer(status, value);
            }
        }
        if route.starts_with("kuvo/library") {
            let asked = |name: &str| query(path, name).map(decoded);
            if let Some((status, kind, body)) = state.library.answer(method, route, &asked, made) {
                if method == "POST" && status < 300 {
                    state.library.tell(made);
                }
                return Ok(Response { status, content_type: Some(kind.into()), body });
            }
        }
        let sample = state.areas.insights.unwrap_or(if state.areas.empty { insights::Sample::Little } else { insights::Sample::Full });
        if let Some((status, value)) = insights::answer(method, route, |name| query(path, name).map(decoded), made, sample) {
            return answer(status, value);
        }
        if let Some((status, value)) = state.area(method, route) {
            return answer(status, value);
        }
        if let Some((status, value)) = areas::fleet(&mut state.areas, method, route, &request.body.clone().unwrap_or(Value::Null)) {
            // Those following your computers hear the list as it is now.
            if status < 300 && let Some((_, now)) = state.area("GET", "kuvo/computers") {
                let line = now.to_string();
                state.computers.retain(|_, sender| sender.send(line.clone()).is_ok());
            }
            return answer(status, value);
        }
        let code_now = state.made.unwrap_or_else(now_ms);
        let added = areas::adding(&mut state.areas, method, route, &request.body.clone().unwrap_or(Value::Null), code_now);
        let body = request.body.clone().unwrap_or(Value::Null);
        let setup = areas::setup(&mut state.areas, method, route);
        let account = state.areas.cloud.as_mut().and_then(|cloud| cloud.answer(method, route, &body));
        if let Some(((status, value), changed)) = setup.or(added).or(account).or_else(|| areas::manage(&mut state.areas, method, route, &body)) {
            // Those following your computers hear the list as it is now.
            if changed && let Some((_, now)) = state.area("GET", "kuvo/computers") {
                let line = now.to_string();
                state.computers.retain(|_, sender| sender.send(line.clone()).is_ok());
            }
            return answer(status, value);
        }
        // The box's projects, each with its folders (`GET kuvo/projects`).
        if (method, route) == ("GET", "kuvo/projects") {
            let projects: Vec<Value> = state.projects.iter().map(|(directory, project)| {
                let mut listed = json!({ "directory": directory, "folders": project.get("folders").cloned().unwrap_or_else(|| json!([])) });
                if let Some(name) = project.get("name") {
                    listed["name"] = name.clone();
                }
                listed
            }).collect();
            return answer(200, json!({ "projects": projects, "worktrees": {} }));
        }
        // Mark Everything as Read (`sessions.read`): every conversation here read, or one project's
        // (`?project=`, `sessions.read.project`); asks still wait.
        if (method, route) == ("POST", "kuvo/sessions/read") {
            if let Some(refusal) = &state.reads_refused {
                return Ok(refusal.clone());
            }
            let project = query(path, "project").map(decoded);
            let mut read = 0;
            for facts in state.sessions.values_mut() {
                let of_it = project.as_ref().is_none_or(|project| facts["project"] == json!(project));
                if of_it && facts.get("unread").is_some_and(|at| !at.is_null()) {
                    if let Some(fields) = facts.as_object_mut() {
                        fields.remove("unread");
                    }
                    read += 1;
                }
            }
            state.list_changed();
            return answer(200, json!({ "read": read }));
        }
        // Remove Project for another of your computers' projects (`computer=` its key): taken
        // there at once, as the box does it, or refused in words (away or switching releases, or
        // COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
        // older); never kept to do later. (A box before it ignores the computer named, and
        // removes the folder of that name here.)
        if matches!((method, route), ("GET", "kuvo/projects/remove") | ("DELETE", "kuvo/projects"))
            && !state.lacks.iter().any(|lacks| lacks == kuvo_box::session_actions::REMOVE_REMOTE)
            && let Some(key) = query(path, "computer").map(decoded).filter(|key| key != "here" && key != "key_stand_in")
        {
            let Some(peer) = state.peers.get(&key).cloned() else {
                return answer(404, json!({ "message": "That computer isn't one of yours any more." }));
            };
            let away = state.setup_standing.contains_key(&key);
            drop(state);
            let name = peer.state().name();
            if away {
                return answer(503, json!({ "message": format!("{name} isn't answering; try again when it's back.") }));
            }
            if peer.state().lacks.iter().any(|lacks| lacks == kuvo_box::session_actions::REMOVE_REMOTE) {
                return answer(501, json!({ "message": format!("{name} needs a newer version of Kuvo to remove projects from here. Try again after Kuvo updates automatically.") }));
            }
            let there = format!("{}&computer=here", path.split_once("&computer=").map_or(path, |(before, _)| before));
            return Transport::send(&peer, &Request { path: there, ..request.clone() });
        }
        // What Remove Project asks first, in the box's words (`projects.remove`): its confirm, and
        // the choice to move the folder to the Trash too (with `computer=`, none where it can't
        // be deleted: the confirm says why).
        if (method, route) == ("GET", "kuvo/projects/remove") {
            let Some(directory) = query(path, "directory").map(decoded).filter(|directory| whole_folder(directory)) else {
                return answer(400, json!({ "message": "Say which folder (directory)." }));
            };
            return answer(200, state.removal_said(&directory, state.folders_kept.as_deref()));
        }
        // Remove Project, as the box does it (`DELETE kuvo/projects`): its sessions archived, the
        // project off the list; nothing on disk is touched (its folder, picked, is only said to go
        // to the Trash, where it's exactly the project's own and can go).
        if (method, route) == ("DELETE", "kuvo/projects") {
            let Some(directory) = query(path, "directory").map(decoded).filter(|directory| whole_folder(directory)) else {
                return answer(400, json!({ "message": "Say which folder (directory)." }));
            };
            if let Some(folder) = body.get("deleteFolder") {
                if folder.as_str() != Some(directory.as_str()) {
                    return answer(400, json!({ "message": "Confirm the project’s exact source folder before deleting it." }));
                }
                if let Some(why) = &state.folders_kept {
                    return answer(400, json!({ "message": why }));
                }
            }
            let mut archived = Vec::new();
            for (id, facts) in state.sessions.iter_mut() {
                if facts["kind"] == json!("project") && facts["project"] == json!(directory) && facts["archived"] != json!(true) {
                    facts["archived"] = json!(true);
                    archived.push(id.clone());
                }
            }
            archived.sort();
            state.projects.remove(&directory);
            state.list_changed();
            return answer(200, json!({ "archived": archived.len(), "sessions": archived }));
        }
        // A folder kept as a project, as the box's `PUT kuvo/projects` keeps it (one kept stays).
        if (method, route) == ("PUT", "kuvo/projects") {
            let Some(directory) = query(path, "directory").map(decoded).filter(|directory| whole_folder(directory)) else {
                return answer(400, json!({ "message": "Say which folder (directory)." }));
            };
            let own = directory.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(&directory).to_owned();
            let named = body.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty() && *name != own).map(str::to_owned);
            let folders: Vec<String> = body.get("folders").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|folder| folder.starts_with('/') && *folder != directory).map(str::to_owned).collect();
            let kept = state.projects.entry(directory.clone()).or_insert_with(|| json!({ "name": own }));
            if let Some(named) = &named {
                kept["name"] = json!(named);
            }
            if body.get("folders").is_some() {
                kept["folders"] = json!(folders);
            }
            let folders = kept["folders"].clone();
            state.list_changed();
            let mut project = json!({ "directory": directory, "folders": if folders.is_null() { json!([]) } else { folders } });
            if let Some(named) = named {
                project["name"] = json!(named);
            }
            return answer(200, json!({ "project": project }));
        }
        let projects: Vec<(String, String)> = state.projects.iter().map(|(directory, project)| (directory.clone(), project["name"].as_str().unwrap_or_default().to_owned())).collect();
        let now = state.made.unwrap_or_else(now_ms);
        // COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
        // (A box from before a bot's job fields doesn't know the route that takes them: it answers
        // as an older box does.)
        if method == "PATCH" && route.starts_with("kuvo/bots/") && (body.get("jobLine").is_some() || body.get("jobDetails").is_some())
            && (state.job_edits_unanswered || state.lacks.iter().any(|name| name == "bots.job-fields"))
        {
            return answer(404, json!({}));
        }
        state.bots.keeps_job = !state.older && !state.lacks.iter().any(|name| name == kuvo_box::bots::MAKE_JOB);
        state.bots.names_itself = !state.older && !state.lacks.iter().any(|name| name == kuvo_box::bots::MAKE_UNNAMED);
        let cut = if method != "GET" && route.starts_with("kuvo/bots/") && (route.ends_with("/memory") || route.ends_with("/memory/restore")) { state.bots.notes.cut } else { bot_notes::Cut::No };
        // COMPAT(2027-06-22): a box from before `bots.memory.remove`.
        if method == "DELETE" && route.starts_with("kuvo/bots/") && route.ends_with("/memory") && state.bots.notes.keeps_all {
            return answer(404, json!({}));
        }
        let closed = || Err(kuvo_box::Error::Unreachable("The connection closed.".into()));
        if cut == bot_notes::Cut::Before {
            return closed();
        }
        let State { bots, marketplace, .. } = &mut *state;
        if let Some((status, mut value)) = bots.answer(method, route, &|name| queries(path, name), &body, &projects, marketplace, now) {
            if cut == bot_notes::Cut::After {
                return closed();
            }
            if route.ends_with("/page") && status==200
                && let Some(schedule)=value["bot"]["session"].as_str().and_then(|s|state.wakes.get(s)) {
                value["sections"][1]=kuvo_protocol::bot_page::page(&value["bot"],&Value::Null,schedule,&Value::Null,now)["sections"][1].clone();
            }
            state.sync_bots();
            if (method, route) == ("POST", "kuvo/bots") && status == 201
                && let (Some(session), model) = (value["bot"]["session"].as_str().map(str::to_owned), body["model"].clone())
                && let Some(needs) = state.starts_waiting(&session, &model) {
                value["needs"] = needs;
            }
            return answer(status, value);
        }
        let (name, here) = (state.name(), !state.elsewhere);
        // (Its own page says what macOS allows its helper, as its permissions' route does.)
        state.settings.computer.permissions = state.permissions.clone();
        if route.starts_with("kuvo/sign-in/") && body["for"].is_string() {
            state.sign_in_waits.asked_for.push(body.clone());
        }
        let answered = state.settings.answer(method, route, &|name| query(path, name).map(decoded), &body, &name, here);
        state.let_go_of_signed_in(route.starts_with("kuvo/sign-in/"));
        if let Some((status, value)) = answered {
            return answer(status, value);
        }
        let folder = request.headers.iter().find(|(name, _)| name == "x-opencode-directory").map(|(_, value)| decoded(value));
        if let ("GET", ["kuvo", "work", "background", session]) = (method, segments.as_slice()) {
            return answer(200, state.background_of(session));
        }
        if let ("GET", ["kuvo", "work", "background", session, "finished"]) = (method, segments.as_slice()) {
            if state.work_bars.pages_fail { return answer(503, json!({ "message": "Not now." })); }
            let now = state.made.unwrap_or_else(now_ms);
            let mut all = state.bots.conversation_work(session, now).unwrap_or_default().1;
            let find = query(path, "find").map(decoded).unwrap_or_default();
            all.retain(|row| row["title"].as_str().unwrap_or_default().to_lowercase().contains(&find));
            let (finished, more) = work_bars::page(&all, "ended", query(path, "before").map(decoded).as_deref(), kuvo_box::background::FINISHED_FIRST);
            return answer(200, json!({ "finished": finished, "more": more }));
        }
        let bars = {
            let state = &mut *state;
            state.work_bars.answer(method, route, &body, folder.as_deref(), &mut state.settings.approval)
        };
        if let Some((status, value)) = bars {
            if method != "GET" {
                state.background_changed();
            }
            return answer(status, value);
        }
        match (method, segments.as_slice()) {
            ("GET", ["kuvo", "wakes", session]) => answer(200, state.wake_schedule(session)),
            ("POST", ["kuvo", "wakes", session, "cancel"]) => {
                let Some(schedule) = state.wakes.get_mut(*session) else { return answer(404, json!({})); };
                let (kind, field, key) = if let Some(key) = body["wake"].as_str() { ("wakes", "cancelKey", key) }
                    else if let Some(key) = body["watch"].as_str() { ("watches", "letters", key) }
                    else { return answer(400, json!({})); };
                let entries = schedule[kind].as_array_mut().expect("schedule entries");
                let before = entries.len();
                entries.retain(|entry| entry[field] != key);
                if entries.len() == before { return answer(404, json!({})); }
                let schedule = schedule.clone();
                if let Some(bot) = state.bots.bots.iter_mut().find(|bot| bot["session"] == *session) {
                    bot["wakes"] = schedule["wakes"][0]["due"].clone();
                    bot["watching"] = json!(schedule["watches"].as_array().map_or(0, Vec::len));
                }
                state.sync_bots();
                state.told(session, Followed::Wakes);
                answer(200, json!({}))
            }
            ("POST", ["kuvo", "wakes", session, "allow"]) => {
                let watches = state.wakes.get_mut(*session).and_then(|schedule| schedule["watches"].as_array_mut());
                let Some(watch) = watches.into_iter().flatten().find(|watch| watch["letters"] == body["watch"]) else { return answer(404, json!({})); };
                if watch["waits"]["allow"]["check"] != body["check"] { return answer(409, json!({ "message": "This check isn’t the one you were shown. Look at it again." })); }
                watch.as_object_mut().expect("a watch").remove("waits");
                watch["next"] = json!(now_ms() / 1000.);
                state.told(session, Followed::Wakes);
                answer(200, state.wake_schedule(session))
            }
            ("GET", ["kuvo", "feedback"]) if state.feedback_unread => answer(500, json!({"message": "The draft couldn’t be read."})),
            ("GET", ["kuvo", "feedback"]) => {
                let mut form = json!({"draft": state.feedback_draft.clone().unwrap_or_else(|| json!({"message": ""}))});
                if !state.feedback_versionless {
                    form["version"] = json!("0.8.0");
                    form["os"] = json!("macOS");
                }
                answer(200, form)
            }
            ("POST", ["kuvo", "feedback"]) => {
                let body = request.body.as_ref().unwrap();
                state.feedback_draft = Some(body["draft"].clone());
                let result = if body["send"] != true {
                    "saved"
                } else if state.feedback_offline {
                    "offline"
                } else {
                    state.feedback_draft = None;
                    "sent"
                };
                answer(200, json!({"state": result}))
            }
            ("GET", ["kuvo", "help"]) | ("POST", ["kuvo", "help", "seen"]) => {
                let news = state.news.get_or_insert_with(|| news_of(include_str!("../../../CHANGELOG.md"))).clone();
                // (Due until an app claims it, which is given it.)
                if method == "POST" && let Some(news) = state.news.as_mut().and_then(Value::as_object_mut) {
                    news.remove("due");
                }
                answer(200, json!({
                    "feedbackForm": true,
                    "version": news["version"],
                    "links": {
                        "changelog": "https://github.com/serhatandic/kuvo/blob/main/CHANGELOG.md",
                        "docs": "https://www.kuvo.run/code/docs/",
                        "feedback": "https://github.com/serhatandic/kuvo/issues/new?template=feedback.yml&environment=Kuvo%200%2E8%2E0%20%C2%B7%20Mac%2C%20Linux",
                    },
                    "news": news,
                }))
            }
            ("GET", ["kuvo", "group_chats"]) if state.search.chats_fail => answer(503, json!({ "message": "The group chats couldn’t be read." })),
            ("GET", ["kuvo", "group_chats"]) if state.search.chats_unreadable => answer(200, json!({ "chats": [] })),
            ("GET", ["kuvo", "group_chats"]) if state.has_group_chats() => {
                let mut rows: Vec<Value> = state.live_group_chat.iter().map(|chat| chat["summary"].clone()).chain(state.group_chat_rows.iter().filter(|row| row["unlisted"].is_null()).cloned()).collect();
                let now = state.made.unwrap_or_else(now_ms);
                for row in rows.iter_mut().filter(|row| row["createdAt"].is_null()) {
                    row["createdAt"] = json!((now - 86_400_000.) as u64);
                }
                let computer = state.live_group_chat.as_ref().map_or_else(|| group_chats::fixture()["members"][0]["person"]["computer"].clone(), |chat| chat["members"][0]["person"]["computer"].clone());
                answer(200, json!({"sequence":1,"computers":[computer],"groupChats":rows}))
            }
            ("GET", ["kuvo", "group_chats", id]) if let Some(row) = state.group_chat_rows.iter().find(|row| row["groupChat"]["id"] == *id) => answer(200, group_chats::opened(row)),
            ("GET", ["kuvo", "group_chats", id]) if state.has_group_chats() && *id != "candidates" && state.group_chat_summary(id).is_none() => answer(404, json!({ "message": "Group chat not found" })),
            ("POST", ["kuvo", "group_chats", id, "viewed"]) if let Some(row) = state.group_chat_rows.iter_mut().find(|row| row["groupChat"]["id"] == *id) => {
                row["unread"] = false.into();
                answer(200, json!({"operation":body["operation"],"groupChat":row["groupChat"],"status":"accepted"}))
            }
            ("GET", ["kuvo", "group_chats", id, "actions"]) if let Some(row) = state.group_chat_summary(id).cloned() => answer(200, group_chats::actions(&row, state.group_chat_held.as_deref())),
            ("POST", ["kuvo", "group_chats", id, what @ ("rename" | "delete")]) if let Some(chat) = state.group_chat_summary(id).map(|row| row["groupChat"].clone()) => {
                let status = if state.group_chat_refuses.is_some() { "failed" } else { "accepted" };
                let mut receipt = json!({"operation":body["operation"],"groupChat":chat,"status":status});
                if let Some(why) = &state.group_chat_refuses {
                    receipt["words"] = why.as_str().into();
                } else if *what == "rename" {
                    state.group_chat_summary(id).expect("it's listed")["name"] = body["name"].clone();
                } else {
                    state.group_chat_rows.retain(|row| row["groupChat"]["id"] != *id);
                    state.live_group_chat.take_if(|chat| chat["summary"]["groupChat"]["id"] == *id);
                }
                answer(200, receipt)
            }
            ("GET", ["kuvo", "group_chats", "group_chat_search"]) if let Some(chat) = &state.live_group_chat => answer(200, chat.clone()),
            ("GET", ["kuvo", "info"]) => {
                let mut features: Vec<&str> = kuvo_box::gate::REQUIRED.to_vec();
                features.extend([
                    "queue", "asks", "file.info", "sign-in.return", "sign-in.forward", "sessions.move", "projects.remove", kuvo_box::session_actions::REMOVE_REMOTE, "sessions.read", kuvo_box::session_actions::READ_PROJECT, kuvo_box::accounts::ACCOUNT_CATALOG,
                    kuvo_box::accounts::SIGN_IN_ACTION, kuvo_box::folders::FOLDER_PATHS, kuvo_box::folders::NEW_FOLDER, kuvo_box::folders::FILE_TEXT_PATH,
                    kuvo_box::sessions::LIST_START, kuvo_box::models::MODEL_DEFAULTS, kuvo_box::models::MODEL_START_CHOICE,
                    kuvo_box::marketplace::INTEGRATIONS, kuvo_box::marketplace::SKILL_CHAT, kuvo_box::marketplace::SKILL_IMPORT,
                    "agents.send-result",
                ]);
                if state.marketplace.looks_advertised() { features.push(kuvo_box::marketplace::look::LOOK); }
                if !state.before_room { features.extend(["settings.room", "settings.away"]); }
                if state.marketplace.fleet_advertised() {
                    features.extend([kuvo_box::marketplace::REMOTE_SIGN_IN, kuvo_box::marketplace::SIGN_IN_ALL, kuvo_box::marketplace::TURN_OFF]);
                }
                if state.has_group_chats() { features.extend([kuvo_box::group_chats::FEATURE, kuvo_box::group_chats::MANAGE_FEATURE]); }
                features.push("box.tray");
                features.push(kuvo_box::boxes::WAITS_FOR_WORK);
                if state.settings.used_elsewhere.is_some() || state.sign_ins_wait() { features.push(kuvo_box::accounts::SIGN_IN_WAITS); }
                features.extend(state.queue.features());
                if state.output_kind_filter { features.push("outputs.kind"); }
                if !state.before_update_here { features.push("computers.update.here"); }
                features.push(kuvo_box::attachments::PREVIEW_FEATURE);
                if state.areas.fleet.is_some() || state.running_release.is_some() { features.extend([crate::fleet::FEATURE, "approval", "approval.fullAccess", "approval.default"]); }
                if state.areas.cloud.is_some() { features.push(kuvo_box::plans::FEATURE); }
                if state.areas.backup.is_some() { features.extend(["box.backups.status", "box.backups"]); }
                // (A machine's box shows its browser live; a Mac's has none of its own.)
                if state.elsewhere { features.push(kuvo_box::browser_view::FEATURE); }
                if state.browser.zooms { features.push(kuvo_box::browser_view::ZOOM); }
                if state.browser.overview { features.extend(["browser.data", kuvo_box::browser_view::PANEL_TABS, kuvo_box::browser_view::PREVIEW_TABS, kuvo_box::browser_view::OVERVIEW]); }
                features.extend([kuvo_box::queue::DELIVERY_FEATURE, kuvo_box::queue::EDIT_FEATURE]);
                if state.setup_lists { features.extend([kuvo_box::sessions::SETUP_LISTS, kuvo_box::sessions::MERGED_SESSIONS, kuvo_box::sessions::MERGED_SESSIONS_CHANGES]); }
                features.push("sessions.unread");
                features.push(kuvo_box::session_actions::READ_MARKS);
                features.extend([kuvo_box::sessions::SUB_SESSIONS, kuvo_box::sessions::BY_BOTS]);
                features.push(kuvo_box::background::PAGES);
                features.push(kuvo_box::notices::RETAINED);
                if state.bot_import.on { features.extend([kuvo_box::bot_import::FEATURE, kuvo_box::bot_import::REMINDERS]); }
                features.push(crate::insights::SUMMARY);
                features.push(kuvo_box::bots::MAKE_JOB);
                features.push(kuvo_box::bots::MAKE_UNNAMED);
                features.push(kuvo_box::bots::JOB_BASE);
                features.push(kuvo_box::bots::PINS);
                features.push(kuvo_box::vault::RUN);
                features.push(kuvo_box::search::NAMES);
                features.push(kuvo_box::vault::REQUEST_KEY);
                features.push(kuvo_box::vault::REQUEST_SAVE);
                if state.trips.is_some() { features.push(kuvo_box::moves::PROJECTS); }
                if !state.startable.is_empty() { features.push(kuvo_box::project_place::STARTABLE); }
                if state.settings.vault.on { features.push(kuvo_box::vault::SSH_KEY_CHECK); }
                features.push(kuvo_box::plan_caps::FEATURE);
                if state.look.is_some() { features.push(kuvo_box::look::FEATURE); }
                features.retain(|name| !state.lacks.iter().any(|lacks| lacks == name));
                if state.older { features.clear(); }
                // (As a box says it of itself, by the list the app draws.)
                let missing: Vec<&str> = kuvo_box::gate::REQUIRED.iter().copied().filter(|name| !features.contains(name)).collect();
                let compatibility = if state.older { json!({ "state": "held", "missing": missing }) } else if missing.is_empty() { json!({ "state": "open" }) } else { json!({ "state": "behind", "missing": missing }) };
                let mut said = json!({ "kind": "mac", "name": state.name(), "app": if state.older { "0.9.0" } else { "1.0.0" }, "engine": "2.3.0", "features": features, "compatibility": compatibility, "agents": true, "started": 1.0, "chats": format!("{HOME}/.kuvo-code/chats"), "integrations": {} });
                if let Some(version) = &state.running_release {
                    said["runningRelease"] = version["current"].clone();
                    said["releaseTarget"] = version["target"].clone();
                    if let Some(phase) = version["line"]["phase"].as_str() { said["releaseStep"] = json!(phase); }
                    if let Some(fill) = version["line"]["fill"].as_f64() { said["releaseFill"] = json!(fill); }
                    if let Some(why) = version["reason"].as_str() { said["releaseProblem"] = json!(why); }
                    if let Some(back) = version["rolledBackTo"].as_str() { said["rolledBackTo"] = json!(back); }
                    said["serverGeneration"] = json!("test-start");
                }
                // (This computer as its own app's first run names it, as a box words it, #5629.)
                if !state.older {
                    said["thisComputer"] = json!({ "called": "this Mac", "starting": "Setting up this Mac…", "failed": "Couldn’t start" });
                }
                said["sendingOffer"] = waiting::sending_offer();
                for (name, value) in &state.info_says {
                    said[name.as_str()] = value.clone();
                }
                // (Another computer's box is a machine's: its bridge's version, and whether it runs.)
                if state.elsewhere {
                    said["thisComputer"] = json!({ "called": "this computer", "starting": "Setting up this computer…", "failed": "Couldn’t start" });
                    let machine = json!({ "kind": "machine", "bridge": said["app"], "running": true, "stopped": false });
                    for (name, value) in machine.as_object().into_iter().flatten() {
                        said[name] = value.clone();
                    }
                    if let Some(said) = said.as_object_mut() {
                        said.remove("app");
                        said.remove("integrations");
                    }
                }
                answer(200, said)
            }
            // Update Now on itself (`computers.update.here`): the release waiting for it is being
            // taken.
            ("POST", ["kuvo", "update"]) if let Some(why) = &state.checks_refused => answer(409, json!({ "message": why })),
            // (Asked to look for one, with none waiting: it does, and says so of itself until it has.)
            ("POST", ["kuvo", "update"]) if body["now"] == json!(true) && state.areas.here_update.is_none() && state.running_release.is_some() => {
                let running = state.running_release.as_ref().map(|release| release["current"].clone());
                state.info_says.insert("releaseCheck".into(), json!("checking"));
                answer(202, json!({ "setUp": true, "version": running, "engine": "2.3.0", "latest": running, "last": null, "updating": "checking", "blocked": null }))
            }
            ("POST", ["kuvo", "update"]) if body["now"] == json!(true) => match state.areas.here_update.as_mut() {
                Some(update) => {
                    update.state = "updating";
                    // (Where it's got to, with the release it's taking, as the box says it.)
                    answer(202, json!({ "setUp": true, "version": areas::HERE_KUVO, "engine": "2.3.0", "latest": areas::HERE_WAITING, "last": null, "updating": "checking", "blocked": null }))
                }
                None => answer(409, json!({ "message": "It has the newest Kuvo already." })),
            },
            // Once handed off, the conversation's queue answers edits and removals.
            (_, ["kuvo", "sessions", _, "delivery", _, ..]) => answer(404, json!({ "message": "That message isn’t waiting here." })),
            ("POST", ["kuvo", "projects", "placements", _, "action"]) => {
                state.project_calls.push(json!({ "route": route, "body": body }));
                // (What its box says of it comes as the page's `project` again.)
                answer(200, json!({ "placement": null }))
            }
            ("GET", ["kuvo", "projects", "startable"]) => {
                let computer = query(path, "computer").map(decoded);
                // (One that sleeps isn't woken for it: its projects as they're kept here.)
                match computer.and_then(|computer| state.startable.get(&computer).cloned()) {
                    Some(projects) => answer(200, json!({ "projects": projects })),
                    None => answer(503, json!({ "message": "That computer isn’t answering." })),
                }
            }
            ("POST", ["kuvo", "sessions", session, "delivery"]) => {
                let owner = query(path, "computer").map(decoded).unwrap_or_else(|| "here".into());
                if owner == "here" {
                    if let Some(why) = state.model_states.get(*session).and_then(|model| model["refusal"].as_str()) {
                        return answer(409, json!({ "message": why }));
                    }
                    drop(state);
                    return Transport::send(self, &send_request(session, &body));
                }
                let id = body["id"].as_str().unwrap();
                if !state.delivery_done.contains(id) && !state.delivery_waiting.iter().any(|(_, _, draft)| draft["id"] == body["id"]) {
                    state.delivery_waiting.push((owner.clone(), (*session).into(), body.clone()));
                }
                answer(202, json!({ "operation": id, "owner": owner, "status": "pending" }))
            }
            // Another computer's conversation, carried: its newest page as that computer answers
            // it, kept; while it's away, the copy kept, said to be its last.
            ("GET", ["kuvo", "peer-session", computer, session, "messages"]) => {
                let (computer, session) = ((*computer).to_owned(), (*session).to_owned());
                let peer = state.peers.get(&computer).cloned();
                let standing = state.setup_standing.get(&computer).copied();
                drop(state);
                let Some(peer) = peer else { return answer(404, json!({ "message": "There’s no such computer in this setup." })) };
                let (down, name) = { let there = peer.state(); (there.down, there.name()) };
                let page = path.split_once('?').map_or("", |(_, query)| query);
                if !down {
                    for prefix in ["", "kuvo/agents/"] {
                        let read = Transport::send(&peer, &Request::get(format!("{prefix}api/session/{session}/message?{page}")));
                        if let Ok(response) = read && response.is_success() {
                            if let Ok(page) = serde_json::from_slice::<Value>(&response.body) {
                                self.state().carried.insert((computer.clone(), session.clone()), page);
                            }
                            return Ok(response);
                        }
                    }
                }
                let kept = self.state().carried.get(&(computer.clone(), session.clone())).map(|page| page["data"].clone());
                let mut away = json!({ "computer": { "id": computer, "name": name } });
                match standing {
                    Some((_, true)) => {
                        away["updating"] = json!(true);
                        if let Some(at) = self.state().setup_back_at.get(&computer) {
                            away["backAt"] = json!(at);
                        }
                    }
                    Some((since, false)) => away["lastSeen"] = json!(since),
                    None => {}
                }
                // (A rented one asleep is on standby, not away, as its box says it.)
                if self.state().sleeps(&computer) {
                    away["standby"] = json!(true);
                    if kept.is_none() { away["missing"] = json!(true); }
                }
                answer(200, json!({ "data": kept.unwrap_or_else(|| json!([])), "away": away }))
            }
            ("GET", ["kuvo", "data", "messages", id]) => {
                answer(200, if state.delivery_done.contains(*id) {
                    json!({ "operation": id, "owner": "key_devbox", "status": "committed", "acceptedAt": now_ms() })
                } else {
                    json!({ "operation": id, "owner": "key_devbox", "status": "pending", "message": "Waiting for the computer it's on." })
                })
            }
            ("GET", ["kuvo", "sessions", session, "delivery"]) => {
                let computer = query(path, "computer").map(decoded).unwrap_or_else(|| "here".into());
                if computer == "here" {
                    return answer(200, state.queue_said(session));
                }
                // The owner's queue (while it answers), then what still waits here for it.
                let mut said = state.peers.get(&computer).filter(|peer| !peer.state().down).map(|peer| peer.state().queue_said(session)).unwrap_or_else(|| {
                    let mut said = json!({ "paused": false, "held": [], "items": [] });
                    waiting::bar(&mut said, false, true);
                    said
                });
                let mut items = said["items"].as_array().cloned().unwrap_or_default();
                // (One that hasn't left here while its computer is away says so, as a box does.)
                let unsent = state.peers.get(&computer).map(|peer| peer.state()).filter(|peer| peer.down).map(|peer| format!("Not sent yet · waiting to reach {}", peer.name()));
                items.extend(state.delivery_waiting.iter().filter(|(key, target, draft)| key == &computer && target.as_str() == *session && !items.iter().any(|item| item["id"] == draft["id"]))
                    .map(|(_, _, draft)| {
                        let delivery = if draft["message"]["delivery"] == "queue" { "queue" } else { "steer" };
                        let files: Vec<_> = draft["message"]["files"].as_array().into_iter().flatten().filter_map(|file| file["name"].as_str()).collect();
                        let mut item = json!({ "id": draft["id"], "words": draft["text"], "files": files, "from": null, "on": "box", "delivery": delivery, "held": false });
                        waiting::item(&mut item, true);
                        item["attachments"] = Value::Array(files.iter().map(|name| attachment(name, draft["text"].as_str().unwrap_or_default())).collect());
                        if let Some(unsent) = &unsent {
                            item["deliveryLine"] = json!(unsent);
                        }
                        item
                    }).collect::<Vec<_>>());
                // (And the queue says it of them all, in the same words.)
                said["items"] = json!(items);
                if let Some(line) = items_line(&said["items"]) {
                    said["deliveryLine"] = json!(line);
                }
                answer(200, said)
            }
            ("GET", ["kuvo", "setup", "sessions", "list", "events"]) if state.setup_lists => {
                let under = query(path, "started") == Some("under") && state.says_subs();
                let apart = query(path, "bots") == Some("apart") && state.keeps_bots_apart();
                drop(state);
                let mut listing = self.merged_sessions();
                if under { list_under(&mut listing, apart); }
                answer(200, listing)
            }
            ("GET", ["kuvo", "setup", "sessions", "events"]) if state.setup_lists => {
                drop(state);
                answer(200, self.setup_sessions())
            }
            ("GET", ["kuvo", "setup", "runs-on", "events"]) if state.setup_lists => {
                drop(state);
                answer(200, self.runs_on())
            }
            ("GET", ["kuvo", "sessions", "list"]) if state.sessions_down => answer(500, json!({ "message": "Sessions couldn’t be read." })),
            ("GET", ["kuvo", "sessions", "list"]) => answer(200, state.line(true)),
            ("GET", ["kuvo", "sessions", "page"]) => {
                let project = query(path, "project").map(decoded).unwrap_or_default();
                let cursor = query(path, "cursor").map(decoded);
                // The sessions bots started, alone.
                if query(path, "bots") == Some("only") {
                    if state.sessions_down {
                        return answer(503, json!({ "message": "The session list isn’t ready." }));
                    }
                    let Some((shown, step)) = cursor.as_deref().map_or(Some((50, 3)), |cursor| shown_of(&cursor.replacen('o', "s", 1))) else {
                        return answer(400, json!({ "message": "That cursor isn't one this box gave. Read the list again." }));
                    };
                    drop(state);
                    let (_, mut theirs) = part_bots(&self.merged_sessions()["sessions"]);
                    if project == "chats" {
                        // (In a project's order: at work first.)
                        for facts in theirs.as_object_mut().into_iter().flat_map(|rows| rows.values_mut()) {
                            facts["project"] = if facts["kind"] == "chat" { json!("chats") } else { Value::Null };
                            facts["kind"] = json!("project");
                        }
                    }
                    return answer(200, project_page(theirs.as_object().into_iter().flatten(), &project, shown, step, 'o', &Under::new()));
                }
                // (A list with what a session started under it, and maybe without the bots'.)
                let lettered = cursor.as_deref().and_then(|cursor| cursor.chars().next()).filter(|letter| matches!(letter, 'u' | 'b'));
                if let Some((letter, (shown, step))) = lettered.and_then(|letter| Some((letter, shown_of(&cursor.as_deref()?.replacen(letter, "s", 1))?))) {
                    drop(state);
                    let sessions = self.merged_sessions()["sessions"].take();
                    let sessions = if letter == 'b' { part_bots(&sessions).0 } else { sessions };
                    let under = under(&sessions);
                    if project == "chats" {
                        let list = cut_beside(&sessions, "chats", shown, letter, &under);
                        return answer(200, json!({ "project": project, "sessions": list["shown"], "total": list["total"], "more": list["more"] }));
                    }
                    return answer(200, project_page(sessions.as_object().into_iter().flatten(), &project, shown, step, letter, &under));
                }
                // (Chats and Pinned: of this box's list, or the setup's, as the cursor says.)
                if matches!(project.as_str(), "chats" | "pinned") {
                    let cursor = cursor.unwrap_or_default();
                    let setup = cursor.starts_with('m');
                    let Some((shown, _)) = shown_of(&cursor.replacen('m', "s", 1)) else {
                        return answer(400, json!({ "message": "That cursor isn't one this box gave. Read the list again." }));
                    };
                    let listing = if setup {
                        drop(state);
                        self.merged_sessions()
                    } else {
                        state.line(true)
                    };
                    let list = cut_list(&listing["sessions"], &project, shown, if setup { 'm' } else { 's' });
                    return answer(200, json!({ "project": project, "sessions": list["shown"], "total": list["total"], "more": list["more"] }));
                }
                match cursor.as_deref().and_then(shown_of) {
                    Some((shown, step)) => answer(200, state.page(&project, shown, step)),
                    None => answer(400, json!({ "message": "That cursor isn't one this box gave. Read the list again." })),
                }
            }
            // (A box's own search, and the setup's: here, the one computer's.)
            ("GET", ["kuvo", "search"] | ["kuvo", "setup", "search"]) => {
                let Some(query) = query(path, "q").map(decoded).map(|q| q.replace('+', " ")).filter(|q| !q.trim().is_empty()) else {
                    return answer(400, json!({ "message": "Say what to search for: q=<words>." }));
                };
                state.search.asked.1 += 1;
                if state.search.fails {
                    return answer(503, json!({ "message": "The conversations couldn’t be read." }));
                }
                let wanted = query.trim().to_lowercase();
                // The latest first, each with the words around where they were found.
                let mut results: Vec<(f64, Value)> = Vec::new();
                for (session, messages) in &state.messages {
                    let said = messages.iter().flat_map(said_in).find(|text| text.to_lowercase().contains(&wanted));
                    if let Some(text) = said {
                        let updated = state.sessions.get(session).and_then(|facts| facts["updated"].as_f64()).unwrap_or(0.0);
                        results.push((updated, json!({ "session": session, "snippet": snippet(&text, &wanted), "info": { "id": session } })));
                    }
                }
                results.sort_by(|a, b| b.0.total_cmp(&a.0));
                let named = |names: &[String]| names.iter().map(|name| json!({ "id": name, "name": name })).collect::<Vec<_>>();
                let (away, incomplete) = (named(&state.search.away), named(&state.search.incomplete));
                let mut found = json!({ "results": results.into_iter().map(|(_, result)| result).collect::<Vec<_>>(), "awayComputers": [], "unavailableComputers": away, "incompleteComputers": incomplete });
                if route.starts_with("kuvo/setup/") && !state.search.notes.is_empty() {
                    found["searchNotes"] = json!(state.search.notes);
                }
                answer(200, found)
            }
            // (The Work Queue's items, from this box's own copy.)
            ("GET", ["kuvo", "setup", "find"]) => {
                let said = |name: &str| query(path, name).map(decoded).map(|said| said.replace('+', " ")).unwrap_or_default();
                let ids: Vec<String> = said("ids").split(',').filter(|id| !id.is_empty()).map(str::to_owned).collect();
                state.search.asked.0 += 1;
                if state.search.names_fail {
                    return answer(503, json!({ "message": "The Work Queue couldn’t be read." }));
                }
                answer(200, state.search.find(said("q").trim(), &ids, state.queue.items()))
            }
            ("GET", ["kuvo", "sessions", "models"]) if state.models_fail => answer(503, json!({ "message": "The engine isn't answering." })),
            ("GET", ["kuvo", "sessions", "models"]) => {
                let asked = query(path, "sessions").map(decoded).unwrap_or_default();
                let mut told = serde_json::Map::new();
                for session in asked.split(',') {
                    if let Some(waits) = state.waiting_model(session) {
                        told.insert(session.into(), waits);
                    } else if let Some(said) = state.model_states.get(session) {
                        // (Null: left out, as the box leaves out one it can't say about yet.)
                        if !said.is_null() {
                            told.insert(session.into(), said.clone());
                        }
                    } else if let Some(model) = state.models.get(session) {
                        let provider = match model["providerID"].as_str() {
                            Some("anthropic" | "claude-code") => Some("claude"),
                            Some("openai" | "codex-cli") => Some("codex"),
                            Some("google") => Some("google"),
                            _ => None,
                        };
                        let mut row = json!({ "model": model, "runs": true });
                        // (A model it can't name goes without one.)
                        if let Some(name) = model_name(model) { row["name"] = json!(name); }
                        if let Some(provider) = provider { row["provider"] = json!(provider); }
                        told.insert(session.into(), row);
                    }
                }
                answer(200, json!({ "sessions": told }))
            }
            ("GET", ["kuvo", "models", "offered"]) => {
                if let Some(offered) = &state.offered_override { return answer(200, offered.clone()); }
                let defaults = query(path, "for") == Some("defaults");
                if state.nothing_runs {
                    let mut said = json!({ "models": [], "known": { "engine": true, "agents": true }, "starting": null, "scoped": defaults, "startChoice": { "label": "Choose a Model", "refusal": "Choose a model to send it." } });
                    state.list_signed_in(&mut said);
                    if query(path, "signIns").is_some() { state.offer_to_sign_in(&mut said, query(path, "signInsRevision")); }
                    return answer(200, said);
                }
                // Each with its side and its efforts, as the box says them.
                let with = |side: &'static str, (mut model, efforts): (Value, Vec<&str>)| -> Value {
                    model["side"] = json!(side);
                    model["efforts"] = json!(efforts);
                    if model.get("aliases").is_none() {
                        model["aliases"] = json!([]);
                    }
                    model
                };
                // (A new computer: only the models that need no account run, and a new session
                // starts on one of them.)
                if state.first_run.only_free {
                    let listed: Vec<Value> = first_run::free_models().into_iter().map(|model| with("engine", model)).collect();
                    return answer(200, json!({ "models": listed, "known": { "engine": true, "agents": true }, "starting": first_run::free_start(), "scoped": defaults }));
                }
                let chiefs = state.bots.primary.as_ref().filter(|chief| chief.signed_in).map(|_| bots::chiefs_model());
                let mut listed: Vec<Value> = chiefs.into_iter().chain(models()).map(|model| with("engine", model)).collect();
                if state.first_run.free {
                    listed.extend(first_run::free_models().into_iter().map(|model| with("engine", model)));
                }
                listed.extend(more_models(state.more_models).into_iter().map(|model| with("engine", model)));
                if state.long_name {
                    listed.push(with("engine", (json!({ "providerID": "openrouter", "id": "long-preview", "name": "DeepSeek R2 Distill Qwen 72B Instruct Preview" }), vec!["low", "medium", "high", "xhigh"])));
                }
                if !state.agents_unknown && state.claude_accounts.is_empty() {
                    listed.extend(agents_models().into_iter().map(|model| with("agents", model)));
                }
                if state.codex && !state.agents_unknown {
                    listed.extend(codex_models().into_iter().map(|model| with("agents", model)));
                }
                if state.grok_build && !state.agents_unknown {
                    listed.extend(grok_build_models().into_iter().map(|model| with("agents", model)));
                }
                if state.antigravity && !state.agents_unknown {
                    listed.extend([("gemini-3-pro", "Gemini 3 Pro"), ("gemini-3-flash", "Gemini 3 Flash"), ("claude-opus-5-5", "Claude Opus 5.5"), ("claude-sonnet-5-5", "Claude Sonnet 5.5")]
                        .map(|(id, name)| with("agents", (json!({ "providerID": "antigravity", "id": id, "name": format!("{name} (Antigravity)") }), vec!["low", "high"]))));
                }
                let accounts = claude_accounts(&state.claude_accounts);
                if !state.agents_unknown {
                    listed.extend(accounts.iter().flat_map(|(provider, _)| CLAUDE_MODELS.iter().map(move |(id, name)| (json!({ "providerID": provider, "id": id, "name": name }), vec!["low", "medium", "high"]))).map(|model| with("agents", model)));
                }
                let mut said = json!({ "models": listed, "known": { "engine": true, "agents": !state.agents_unknown }, "starting": { "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" } });
                // (A side chat about to start: on its conversation's model, in its folder.)
                if let Some(main) = query(path, "side").map(decoded) {
                    if let Some(model) = state.models.get(&main).filter(|_| state.waits_for_agent(&main).is_none()) {
                        said["starting"] = model.clone();
                    }
                    said["scoped"] = json!(true);
                }
                if query(path, "session").map(decoded).is_some_and(|id| state.bots.bots.iter().any(|bot| bot["session"].as_str() == Some(id.as_str()))) {
                    said["scoped"] = json!(true);
                    said["models"].as_array_mut().unwrap().retain(|model| model["side"] == "engine");
                    said["note"] = json!("To use a coding agent in this bot, change its model in Edit Bot.");
                }
                if defaults {
                    said["scoped"] = json!(true);
                    said["models"].as_array_mut().unwrap().retain(|model| model["hidden"] != true && model["retiring"] != true);
                }
                if !state.no_stars {
                    said["starred"] = json!(state.starred);
                    let mut providers: Vec<Value> = PROVIDERS.iter().filter(|(id, _)| accounts.is_empty() || *id != "claude-code").map(|(id, name)| json!({ "id": id, "name": name })).collect();
                    providers.extend(accounts.into_iter().map(|(_, provider)| provider));
                    if state.codex {
                        let mut codex = json!({ "id": "codex-cli", "name": "Codex" });
                        if let Some(speed) = state.speeds.get("codex-cli").filter(|speed| !speed.is_null()) {
                            codex["speed"] = speed.clone();
                        }
                        providers.push(codex);
                    }
                    if state.grok_build {
                        providers.push(json!({ "id": "cursor", "name": "Grok Build" }));
                    }
                    if state.antigravity {
                        providers.push(json!({ "id": "antigravity", "name": "Antigravity" }));
                    }
                    said["providers"] = json!(providers);
                }
                state.list_signed_in(&mut said);
                if query(path, "signIns").is_some() { state.offer_to_sign_in(&mut said, query(path, "signInsRevision")); }
                answer(200, said)
            }
            ("GET", ["kuvo", "models", "look"]) if let Some(look) = &state.look => answer(200, look.clone()),
            ("POST", ["kuvo", "models", "look"]) if state.look.is_some() => {
                if let Some(pressed) = state.look_pressed.take() {
                    state.look = Some(pressed);
                }
                answer(200, state.look.clone().unwrap_or_default())
            }
            ("POST", ["kuvo", "models", "speed"]) => {
                let body = request.body.clone().unwrap_or(Value::Null);
                let (Some(provider), Some(speed)) = (body["providerID"].as_str(), body.get("speed")) else {
                    return answer(400, json!({ "message": "Say which provider (providerID) and its speed (speed: a speed's id, or null for Standard)." }));
                };
                state.speeds.insert(provider.to_owned(), speed.clone());
                answer(200, json!({ "providerID": provider, "speed": speed }))
            }
            ("POST", ["kuvo", "models", "starred"]) if !state.no_stars => {
                let body = request.body.clone().unwrap_or_default();
                let (Some(provider), Some(id), Some(starred)) = (body["providerID"].as_str(), body["id"].as_str(), body["starred"].as_bool()) else {
                    return answer(400, json!({ "message": "Say which model (providerID, id) and whether it's starred (starred, true or false)." }));
                };
                let model = json!({ "providerID": provider, "id": id });
                let had = state.starred.contains(&model);
                if starred && !had {
                    state.starred.push(model);
                } else if !starred {
                    state.starred.retain(|each| *each != model);
                }
                answer(200, json!({ "starred": state.starred }))
            }
            ("POST", ["kuvo", "messages", "parts"]) => {
                let texts = request.body.as_ref().and_then(|body| body["texts"].as_array().cloned()).unwrap_or_default();
                answer(200, json!({ "parts": texts.iter().map(|text| json!({ "words": text })).collect::<Vec<_>>() }))
            }
            ("POST", ["kuvo", "sessions"]) => {
                let body = request.body.clone().unwrap_or(Value::Null);
                // (One whose project is put on the computer it runs on as it starts: forwarded
                // there, as the box does.)
                if body["project"].is_object()
                    && let Some(peer) = body["computer"].as_str().and_then(|computer| state.peers.get(computer).cloned())
                {
                    drop(state);
                    return Transport::send(&peer, request);
                }
                // (A side chat: in its conversation's folder, on its model, listed only with it.)
                let side = body["side"].as_str().map(str::to_owned);
                if let Some(main) = &side
                    && !state.sessions.contains_key(main)
                {
                    return answer(404, json!({ "message": "There's no such conversation here." }));
                }
                let id = state.id("ses_new");
                let now = now_ms();
                // (One put here as it starts: in its folder as it was where it's from.)
                let (kind, mut folder, project) = match (&side, body["project"].as_str().or_else(|| body["project"]["source"].as_str())) {
                    (Some(main), _) => ("hidden", state.sessions[main]["directory"].as_str().unwrap_or(HOME).to_owned(), state.sessions[main]["project"].as_str().map(str::to_owned)),
                    (None, Some(project)) => ("project", project.to_owned(), Some(project.to_owned())),
                    (None, None) => ("chat", format!("{HOME}/.kuvo-code/chats"), None),
                };
                // (A worktree of its own, as the box makes one, on a branch of its own.)
                let worktree = body["worktree"] == json!(true) && project.is_some();
                if worktree {
                    folder = format!("{HOME}/.kuvo-code/worktrees/{}", id.trim_start_matches("ses_"));
                }
                if let Some(approval) = body["approval"].as_str() {
                    if approval == "fullAccess" && !state.settings.approval.full_access {
                        return answer(409, json!({ "message": "Full Access isn’t on for this computer.", "reason": "fullAccessOff" }));
                    }
                    state.work_bars.approvals.insert(id.clone(), approval.to_owned());
                }
                state.starts.push(json!({ "session": id, "worktree": worktree, "approval": body["approval"], "side": body["side"] }));
                let mut facts = json!({ "kind": kind, "directory": folder, "created": now, "updated": now });
                if let Some(project) = &project {
                    facts["project"] = json!(project);
                }
                if let Some(main) = &side {
                    facts["sideOf"] = json!(main);
                }
                state.sessions.insert(id.clone(), facts);
                let own = side.as_ref().and_then(|main| state.models.get(main).cloned());
                let model = body.get("model").filter(|model| model.is_object()).cloned().or(own).unwrap_or(json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
                state.models.insert(id.clone(), model.clone());
                state.messages.insert(id.clone(), Vec::new());
                state.list_changed();
                let mut started = json!({ "session": id, "title": null, "folder": folder, "project": project });
                if let Some(needs) = state.starts_waiting(&id, &model) { started["needs"] = needs; }
                answer(200, started)
            }
            ("POST", ["kuvo", "marketplace", "skill-chat"]) => {
                let body = request.body.clone().unwrap_or(Value::Null);
                let (status, begun) = state.skill_chat(body["skill"].as_str());
                answer(status, begun)
            }
            ("POST", ["kuvo", "sessions", session, "stop"]) => {
                let session = (*session).to_owned();
                state.running.remove(&session);
                state.pending_compacts.remove(&session);
                if let Some(facts) = state.sessions.get_mut(&session) {
                    facts["running"] = json!(false);
                }
                state.list_changed();
                state.emit("session.execution.interrupted", json!({ "sessionID": session }));
                answer(200, json!({ "paused": state.paused.contains(&session), "held": [] }))
            }
            ("GET", ["kuvo", "sessions", session, "sides"]) => answer(200, json!({ "sides": state.side_chats(session) })),
            ("GET", ["kuvo", "sessions", session, "sides", "events"]) => answer(200, json!({ "sides": state.side_chats(session) })),
            ("GET", ["kuvo", "sessions", session, "actions"]) => {
                let (status, value) = state.session_actions_response(session);
                answer(status, value)
            }
            ("POST", ["kuvo", "sessions", session, "read"]) => {
                if state.unread_before_import.contains(*session) {
                    return answer(404, json!({"message": "That conversation isn't here."}));
                }
                let Some(facts) = state.sessions.get_mut(*session) else {
                    return answer(404, json!({"message": "That conversation isn't here."}));
                };
                let unread = facts.as_object_mut().unwrap().remove("unread");
                let read = unread.is_some();
                if state.stale_after_read.contains(*session) && let Some(unread) = unread {
                    state.stale_unread.insert((*session).to_owned(), unread);
                }
                state.list_changed();
                answer(200, json!({"read": read}))
            }
            ("POST", ["kuvo", "sessions", session, "pin"]) => {
                let session = (*session).to_owned();
                if let Some(held) = state.held_sessions.get(&session).cloned() {
                    return answer(409, json!({ "message": held }));
                }
                let Some(facts) = state.sessions.get_mut(&session) else {
                    return answer(404, json!({ "message": "There’s no such session." }));
                };
                if State::is_subagent(facts) {
                    return answer(409, json!({ "message": "Subagent sessions change with their parent session." }));
                }
                let pinned = body.get("pinned").and_then(Value::as_bool).unwrap_or(false);
                if pinned {
                    facts["pinned"] = json!(true);
                } else if let Some(obj) = facts.as_object_mut() {
                    obj.remove("pinned");
                }
                let info = facts.clone();
                state.list_changed();
                answer(200, json!({ "session": session, "info": info }))
            }
            // A conversation moved into a project here, its conversation and all (`sessions.move`).
            ("POST", ["kuvo", "sessions", session, "move"]) => {
                let session = (*session).to_owned();
                let directory = body.get("directory").and_then(Value::as_str).unwrap_or_default().to_owned();
                if !directory.starts_with('/') {
                    return answer(400, json!({ "message": "Say where it goes (directory, a full path)." }));
                }
                let Some(facts) = state.sessions.get_mut(&session) else {
                    return answer(404, json!({ "message": "That conversation isn't here." }));
                };
                if State::is_subagent(facts) {
                    return answer(409, json!({ "message": "Only a conversation of its own moves into a project." }));
                }
                if !state.projects.contains_key(&directory) {
                    return answer(404, json!({ "message": "That project isn’t on this computer anymore." }));
                }
                let facts = state.sessions.get_mut(&session).expect("found above");
                facts["kind"] = json!("project");
                facts["project"] = json!(directory);
                facts["directory"] = json!(directory);
                let info = facts.clone();
                state.list_changed();
                answer(200, json!({ "session": session, "directory": directory, "info": info }))
            }
            ("POST", ["kuvo", "sessions", session, "archive"]) => {
                let session = (*session).to_owned();
                if let Some(held) = state.held_sessions.get(&session).cloned() {
                    return answer(409, json!({ "message": held }));
                }
                let archived = body.get("archived").and_then(Value::as_bool).unwrap_or(false);
                if !archived && state.engine_archived.contains(&session) {
                    return answer(409, json!({ "message": "This session was archived by the engine and can’t be unarchived here." }));
                }
                let info = {
                    let Some(facts) = state.sessions.get_mut(&session) else {
                        return answer(404, json!({ "message": "There’s no such session." }));
                    };
                    if State::is_subagent(facts) {
                        return answer(409, json!({ "message": "Subagent sessions change with their parent session." }));
                    }
                    if archived {
                        facts["archived"] = json!(true);
                        if let Some(obj) = facts.as_object_mut() {
                            obj.remove("asked");
                        }
                    } else if let Some(obj) = facts.as_object_mut() {
                        obj.remove("archived");
                    }
                    facts.clone()
                };
                if archived {
                    state.asks.remove(&session);
                    state.told(&session, Followed::Asks);
                }
                state.list_changed();
                answer(200, json!({ "session": session, "info": info }))
            }
            ("POST", ["kuvo", "sessions", session, "rename"]) => {
                let session = (*session).to_owned();
                if let Some(held) = state.held_sessions.get(&session).cloned() {
                    return answer(409, json!({ "message": held }));
                }
                let title = body.get("title").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                if title.is_empty() {
                    return answer(400, json!({ "message": "Give the session a name." }));
                }
                let Some(facts) = state.sessions.get_mut(&session) else {
                    return answer(404, json!({ "message": "There’s no such session." }));
                };
                if State::is_subagent(facts) {
                    return answer(409, json!({ "message": "Subagent sessions change with their parent session." }));
                }
                facts["title"] = json!(title);
                let info = facts.clone();
                state.list_changed();
                answer(200, json!({ "session": session, "info": info }))
            }
            ("DELETE", ["kuvo", "sessions", session]) => {
                let session = (*session).to_owned();
                if let Some(held) = state.held_sessions.get(&session).cloned() {
                    return answer(409, json!({ "message": held }));
                }
                if let Some(seen) = body.get("seen")
                    && state.session_actions_response(&session).1["seen"] != *seen
                {
                    return answer(409, json!({ "message": "It changed since you read it." }));
                }
                if let Some(facts) = state.sessions.get(&session) {
                    if State::is_subagent(facts) {
                        return answer(409, json!({ "message": "Subagent sessions change with their parent session." }));
                    }
                    let directory = facts["directory"].as_str().map(str::to_owned);
                    state.sessions.remove(&session);
                    state.models.remove(&session);
                    state.messages.remove(&session);
                    state.running.remove(&session);
                    state.pending_compacts.remove(&session);
                    state.asks.remove(&session);
                    state.queues.remove(&session);
                    state.engine_archived.remove(&session);
                    if let Some(dir) = directory {
                        let any_left = state.sessions.values().any(|other| State::is_conversation(other) && other["directory"] == json!(dir));
                        if !any_left && let Some(git) = state.git.as_mut()
                            && git.repos.get(&dir).is_some_and(|repo| repo.into.is_some())
                        {
                            git.repos.remove(&dir);
                        }
                    }
                    state.list_changed();
                }
                answer(200, json!({ "session": session }))
            }
            ("POST", ["kuvo", "sessions", "deletes"]) => {
                let ids: Vec<String> = body
                    .get("sessions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if ids.is_empty() {
                    return answer(400, json!({ "message": "Choose at least one session to delete." }));
                }
                let present: Vec<&str> = ids
                    .iter()
                    .map(String::as_str)
                    .filter(|id| state.sessions.get(*id).is_some_and(State::is_conversation))
                    .collect();
                if present.is_empty() {
                    return answer(404, json!({ "message": "None of those sessions are here anymore." }));
                }
                if present.len() == 1 {
                    let id = present[0];
                    return answer(200, state.delete_confirm_for(id, &state.sessions[id]));
                }
                let worktree = state.worktree_delete_sentence(&present);
                let mut parts = vec!["Their messages and undo snapshots go too.".to_owned()];
                if worktree != "This can’t be undone." {
                    parts.push(worktree.to_owned());
                }
                parts.push("This can’t be undone.".to_owned());
                answer(
                    200,
                    json!({
                        "title": format!("Delete {} sessions?", ids.len()),
                        "message": parts.join(" "),
                        "label": "Delete"
                    }),
                )
            }
            ("GET", ["kuvo", "sessions", session, "mentions"]) if *session == "new" || state.sessions.contains_key(*session) => {
                let wanted = query(path, "q").map(decoded).unwrap_or_default().to_lowercase();
                let mentions: Vec<Value> = match query(path, "for") {
                    Some("files") => FILES
                        .iter()
                        .filter(|file| file.to_lowercase().contains(&wanted))
                        .take(8)
                        .map(|file| {
                            let (folder, name) = file.rsplit_once('/').unwrap_or(("", file));
                            json!({ "text": format!("@{file}"), "title": name, "detail": if folder.is_empty() { Value::Null } else { json!(folder) }, "kind": "file", "session": null })
                        })
                        .collect(),
                    Some("agents") => {
                        let listed_bots: Vec<Value> = state.bots.bots.iter().chain(&state.bots.elsewhere).cloned().collect();
                        let mentions = mentions::suggestions(&listed_bots, &[], Some(session), &wanted);
                        return answer(200, json!(kuvo_protocol::routes::get_kuvo_sessions_id_mentions::Status200 { mentions }));
                    }
                    _ => return answer(400, json!({ "message": "Say which: for=files or for=agents." })),
                };
                answer(200, json!({ "mentions": mentions }))
            }
            ("POST", ["kuvo", "sessions", session, "queue", "resume"]) => {
                state.paused.remove(*session);
                state.try_refused_again(session);
                state.told(*session, Followed::Queue);
                answer(200, json!({ "paused": false, "held": [] }))
            }
            ("GET", ["kuvo", "sessions", session, "queue"]) if state.sessions.contains_key(*session) => {
                answer(200, state.queue_said(session))
            }
            // Steer: for the agent's next step (one on the box, or with nothing running, goes now).
            // Send Now: to the agent at once, setting a stopped queue going.
            ("POST", ["kuvo", "sessions", session, "queue", "reorder"]) => {
                let Some(queue) = state.queues.get_mut(*session) else { return answer(404, json!({ "message": "There's no such conversation here." })) };
                let (item, anchor) = (&body["item"], &body["anchor"]);
                let (Some(from), Some(mut at)) = (queue.iter().position(|row| row["id"] == *item), queue.iter().position(|row| row["id"] == *anchor)) else {
                    return answer(409, json!({ "message": "Those messages can’t be moved now." }));
                };
                let row = queue.remove(from);
                if from < at { at -= 1; }
                queue.insert(at + usize::from(body["before"] == false), row);
                state.told(session, Followed::Queue);
                answer(200, state.queue_said(session))
            }
            ("POST", ["kuvo", "sessions", session, "queue", item, how @ ("steer" | "now")]) => {
                let session = (*session).to_owned();
                let running = state.running.contains(&session);
                let Some(queue) = state.queues.get_mut(&session) else { return answer(404, json!({ "message": "It isn’t waiting any more." })) };
                let Some(at) = queue.iter().position(|each| each["id"] == json!(item)) else { return answer(404, json!({ "message": "It isn’t waiting any more." })) };
                let goes_now = *how == "now" || !running || queue[at]["on"] == json!("box");
                if goes_now {
                    let gone = queue.remove(at);
                    let now = now_ms();
                    let message = user(gone["id"].as_str().unwrap_or_default(), now, gone["words"].as_str().unwrap_or_default());
                    state.messages.entry(session.clone()).or_default().push(message);
                } else {
                    queue[at]["delivery"] = json!("steer");
                }
                state.queue_asked.push(format!("{how} {item}"));
                // (Steer lets only that one go: a stopped queue stays stopped.)
                if goes_now {
                    state.paused.remove(&session);
                }
                state.told(&session, Followed::Queue);
                answer(200, json!({ "paused": false, "held": [] }))
            }
            // Edit in place: opened with its words, files and revision; saved only from that one.
            ("GET", ["kuvo", "sessions", session, "queue", item, "edit"]) => {
                let waiting = state.queues.get(*session).and_then(|queue| queue.iter().find(|row| row["id"] == json!(item)).cloned());
                let Some(row) = waiting else {
                    let delivered = state.messages.get(*session).is_some_and(|rows| rows.iter().any(|row| row["id"] == json!(item)));
                    return answer(404, json!({ "message": if delivered { "It already went to the agent." } else { "It isn’t waiting any more." }, "delivered": delivered }));
                };
                state.editing.insert(((*session).to_owned(), (*item).to_owned()));
                let files: Vec<Value> = state.queued_files.get(*item).cloned().unwrap_or_default();
                answer(200, json!({ "id": item, "words": row["words"], "draft": row.get("draft").unwrap_or(&row["words"]), "files": files, "attached": files, "revision": row["revision"].as_u64().unwrap_or(0) }))
            }
            ("POST", ["kuvo", "sessions", session, "queue", item, "edit"]) => {
                let session = (*session).to_owned();
                let delivered = state.messages.get(&session).is_some_and(|rows| rows.iter().any(|row| row["id"] == json!(item)));
                let Some(row) = state.queues.get_mut(&session).and_then(|queue| queue.iter_mut().find(|row| row["id"] == json!(item))) else {
                    let mut said = json!({ "message": if delivered { "It already went to the agent." } else { "It isn’t waiting any more." }, "delivered": delivered });
                    let note = if delivered { "It already went to the agent · Send your change as a new message" } else { "It isn’t waiting any more · Send your change as a new message" };
                    said["note"] = json!(state.edit_note.as_deref().unwrap_or(note));
                    return answer(404, said);
                };
                let revision = row["revision"].as_u64().unwrap_or(0);
                if body["revision"].as_u64() != Some(revision) {
                    return answer(409, json!({ "message": "It was changed meanwhile.", "revision": revision, "note": "It was changed elsewhere meanwhile. Save again to put yours in its place." }));
                }
                let files: Vec<Value> = body["files"].as_array().cloned().unwrap_or_default();
                row["words"] = body["words"].clone();
                row["files"] = json!(files.iter().filter_map(|file| file["name"].as_str()).collect::<Vec<_>>());
                row["revision"] = json!(revision + 1);
                state.queued_files.insert((*item).to_owned(), files);
                state.queue_asked.push(format!("edit {item}"));
                state.editing.remove(&(session.clone(), (*item).to_owned()));
                state.told(&session, Followed::Queue);
                // Saved: when nothing runs, it goes on now in its place.
                if !state.running.contains(&session) && !state.paused.contains(&session) {
                    let queued = state.queues.get_mut(&session).and_then(|queue| queue.iter().position(|row| row["id"] == json!(item)).map(|at| queue.remove(at)));
                    if let Some(gone) = queued {
                        let message = user(item, now_ms(), gone["words"].as_str().unwrap_or_default());
                        state.messages.entry(session.clone()).or_default().push(message);
                        state.emit("session.inbox.delivered", json!({ "sessionID": session, "inboxID": item }));
                        state.told(&session, Followed::Queue);
                    }
                }
                answer(200, json!({ "paused": state.paused.contains(&session), "held": [], "edited": { "id": item, "revision": revision + 1 } }))
            }
            ("POST", ["kuvo", "sessions", session, "queue", item, "edit", "renew"]) => {
                let held = state.editing.contains(&((*session).to_owned(), (*item).to_owned()));
                state.queue_renewed.push(format!("renew {item}"));
                answer(200, json!({ "held": held }))
            }
            ("POST", ["kuvo", "sessions", session, "queue", item, "edit", "cancel"]) => {
                let session = (*session).to_owned();
                state.editing.remove(&(session.clone(), (*item).to_owned()));
                state.queue_asked.push(format!("cancel {item}"));
                if !state.queues.get(&session).is_some_and(|queue| queue.iter().any(|row| row["id"] == json!(item))) {
                    return answer(404, json!({ "message": "It isn’t waiting any more." }));
                }
                // Let go: its original waits as it was, and goes on now when nothing runs.
                if !state.running.contains(&session) && !state.paused.contains(&session) {
                    let queued = state.queues.get_mut(&session).and_then(|queue| queue.iter().position(|row| row["id"] == json!(item)).map(|at| queue.remove(at)));
                    if let Some(gone) = queued {
                        let message = user(item, now_ms(), gone["words"].as_str().unwrap_or_default());
                        state.messages.entry(session.clone()).or_default().push(message);
                        state.emit("session.inbox.delivered", json!({ "sessionID": session, "inboxID": item }));
                        state.told(&session, Followed::Queue);
                    }
                }
                answer(200, json!({ "paused": state.paused.contains(&session), "held": [] }))
            }
            ("DELETE", ["kuvo", "sessions", session, "queue", item]) => {
                let gone = || answer(404, json!({ "message": "It isn’t waiting any more." }));
                let Some(queue) = state.queues.get_mut(*session) else { return gone() };
                let Some(at) = queue.iter().position(|each| each["id"] == json!(item)) else { return gone() };
                let removed = queue.remove(at);
                let session = (*session).to_owned();
                // Each as it was sent (a picture with its bytes as it is); a fixture's from Downloads.
                let files: Vec<Value> = state.queued_files.remove(*item).unwrap_or_else(|| removed["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| json!({ "uri": format!("file://{HOME}/Downloads/{name}"), "name": name })).collect());
                let words = removed["words"].clone();
                state.told(&session, Followed::Queue);
                answer(200, json!({ "paused": false, "held": [], "removed": { "id": item, "text": words, "words": words, "draft": removed.get("draft").cloned().unwrap_or(words), "files": files, "attached": files, "delivery": removed["delivery"] } }))
            }
            ("GET", ["kuvo", "sessions", session, "asks"]) if state.sessions.contains_key(*session) || state.asks.contains_key(*session) => answer(200, state.ask_list(session)),
            ("GET", ["kuvo", "sessions", _, "asks"]) => answer(404, json!({ "message": "There's no such conversation here." })),
            ("POST", ["kuvo", "vault", "asks", ask]) => {
                let body = request.body.as_ref().unwrap();
                let session = body["session"].as_str().unwrap();
                if body["answer"] == "saved" && let Some(came) = &mut state.vault_untold {
                    *came += 1;
                    return answer(if *came == 1 { 425 } else { 404 }, json!({}));
                }
                let Some(asks) = state.asks.get_mut(session) else { return answer(404, json!({})) };
                let Some(at) = asks.iter().position(|each| each["id"] == json!(ask)) else { return answer(404, json!({})) };
                if body["answer"] == "reserveKey" && !asks[at]["addApiKey"].is_object() && !asks[at]["addItem"].is_object() {
                    return answer(409, json!({"message":"Entry unavailable."}));
                }
                if body["answer"] == "reserveSave" {
                    if !asks[at]["saveItem"].is_object() { return answer(409, json!({"message":"Entry unavailable."})); }
                    let conflict = &asks[at]["saveConflict"];
                    if conflict.is_object() && conflict["name"] == body["name"] && body["replaceSaved"] != conflict["replace"] {
                        return answer(409, json!({"message":"That name is taken.", "saveConflict":conflict}));
                    }
                }
                if body["answer"] == "allowKey" || body["answer"] == "saved" {
                    asks.remove(at);
                }
                answer(200, json!({}))
            }
            ("POST", ["kuvo", "sessions", session, "asks", ask]) => {
                let body = request.body.clone().unwrap_or(Value::Null);
                if let Some((status, said)) = state.proposal_answered(session, ask, &body) {
                    return answer(status, said);
                }
                // (An answer given already, by its message: another choice.)
                if ask.starts_with("msg_ask_") {
                    return answer(200, json!({}));
                }
                let Some(asks) = state.asks.get_mut(*session) else { return answer(404, json!({ "message": "There's no such conversation here." })) };
                let Some(at) = asks.iter().position(|each| each["id"] == json!(ask)) else { return answer(404, json!({ "message": "It isn't waiting any more." })) };
                asks.remove(at);
                let asking = (*session).to_owned();
                if asks.is_empty()
                    && let Some(facts) = state.sessions.get_mut(*session)
                {
                    facts.as_object_mut().map(|facts| facts.remove("asked"));
                }
                state.list_changed();
                state.told(&asking, Followed::Asks);
                answer(200, json!({}))
            }
            ("POST", ["kuvo", "sessions", session, "send"]) => {
                let session = (*session).to_owned();
                if !state.sessions.contains_key(&session) {
                    return answer(404, json!({ "message": "There's no such session." }));
                }
                if let Some(words) = &state.sends_refused {
                    return answer(409, json!({ "message": words }));
                }
                if state.sends_fail {
                    return answer(503, json!({ "message": "The engine isn't answering. Try again in a moment." }));
                }
                state.bring_back(&session);
                let body = request.body.clone().unwrap_or(Value::Null);
                let words = body["words"].as_str().unwrap_or("").to_owned();
                let id = body["id"].as_str().map(str::to_owned).unwrap_or_else(|| state.id("msg"));
                // For after the run, while one runs (or a Stop holds the queue): it waits in the queue.
                // (Steered in while it runs, on a box that says so, it waits for the agent's next step.)
                let steered = body["delivery"] == json!("steer") && state.running.contains(&session);
                let waits = state.chief_waits(&session).is_some() || state.waits_for_agent(&session).is_some();
                if waits || (body["delivery"] == json!("queue") || steered) && body["command"].is_null() && (state.running.contains(&session) || state.paused.contains(&session)) {
                    let on = if waits || state.paused.contains(&session) { "box" } else { "engine" };
                    let delivery = if steered { "steer" } else { "queue" };
                    let files: Vec<Value> = body["files"].as_array().into_iter().flatten().filter_map(|file| file["name"].as_str().map(|name| json!(name))).collect();
                    if let Some(sent) = body["files"].as_array().filter(|sent| !sent.is_empty()) {
                        state.queued_files.insert(id.clone(), sent.clone());
                    }
                    state.queues.entry(session.clone()).or_default().push(json!({ "id": id, "words": words, "files": files, "from": null, "on": on, "delivery": delivery, "held": false }));
                    state.told(&session, Followed::Queue);
                    return answer(200, if on == "box" { json!({ "waits": true }) } else { json!({}) });
                }
                let now = now_ms();
                let message = match body["command"].as_str() {
                    // A command's message is the prompt it sent, with no parts kept.
                    Some(command) => json!({ "type": "user", "id": id, "time": { "created": now }, "text": format!("Run the project's {command} command. {words}").trim().to_owned() }),
                    None => {
                        let mut message = user(&id, now, &words);
                        // The files it brought, as the box keeps them with its parts.
                        let paths: Vec<String> = body["files"].as_array().into_iter().flatten().filter_map(|file| file["uri"].as_str()).filter(|uri| uri.starts_with("file://")).map(|uri| decoded(uri.trim_start_matches("file://"))).collect();
                        // Those that came with their bytes, kept with it (the box keeps them on its disk).
                        let carried: Vec<Value> = body["files"].as_array().into_iter().flatten().filter_map(|file| {
                            let uri = file["uri"].as_str().filter(|uri| uri.starts_with("data:"))?;
                            let mime = uri.trim_start_matches("data:").split([';', ',']).next().unwrap_or("");
                            Some(json!({ "mime": mime, "name": file["name"], "source": { "type": "uri", "uri": uri } }))
                        }).collect();
                        if !paths.is_empty() && !state.drops_files {
                            message["metadata"]["kuvo"]["parts"]["paths"] = json!(paths);
                        }
                        if !carried.is_empty() && !state.drops_files {
                            message["files"] = json!(carried);
                        }
                        // What was pasted in its words, kept with its parts as the box keeps them.
                        let given: Vec<kuvo_box::parts::Pasted> = serde_json::from_value(body["pasted"].clone()).unwrap_or_default();
                        let pasted = kuvo_box::parts::pasted_in(&words, given);
                        if !pasted.is_empty() {
                            message["metadata"]["kuvo"]["parts"]["pasted"] = json!(pasted);
                        }
                        message
                    }
                };
                state.messages.entry(session.clone()).or_default().push(message);
                if let Some(facts) = state.sessions.get_mut(&session) {
                    facts["updated"] = json!(now);
                    if facts["title"].is_null() {
                        facts["title"] = json!(title_from(&words));
                    }
                }
                state.list_changed();
                state.emit("session.inbox.delivered", json!({ "sessionID": session }));
                drop(state);
                if self.inner.replies == Replies::Live {
                    self.reply(session, words);
                }
                answer(200, json!({}))
            }
            ("POST", ["api", "session", session, "compact"]) | ("POST", ["kuvo", "agents", "api", "session", session, "compact"]) => {
                let Some(facts) = state.sessions.get(*session) else {
                    return answer(404, json!({ "message": "There's no such session." }));
                };
                if State::is_subagent(facts) {
                    return answer(400, json!({ "message": "A subagent's conversation can't be summarized: summarize the conversation that started it." }));
                }
                if state.sends_fail {
                    return answer(503, json!({ "message": "The engine isn't answering. Try again in a moment." }));
                }
                if state.running.contains(*session) {
                    if state.pending_compacts.insert((*session).to_owned()) {
                        let inbox_id = state.id("msg");
                        state.emit("session.inbox.enqueued", json!({ "sessionID": session, "inboxID": inbox_id, "item": { "type": "compaction", "payload": {}, "delivery": "steer" } }));
                    }
                    return answer(200, json!({ "data": { "state": "waiting" } }));
                }
                if state.messages.get(*session).is_none_or(Vec::is_empty) {
                    return answer(400, json!({ "message": "There’s nothing to summarize yet." }));
                }
                let id = state.id("msg");
                let now = now_ms();
                state.emit("session.compaction.started", json!({ "sessionID": session, "reason": "manual" }));
                state.messages.entry((*session).to_owned()).or_default().push(json!({
                    "type": "compaction", "id": id, "time": { "created": now, "completed": now },
                    "status": "completed", "title": "Conversation summarized", "reason": "manual", "summary": "Kept the decisions and current work for the next turn."
                }));
                state.emit("session.compaction.ended", json!({ "sessionID": session }));
                if let Some(facts) = state.sessions.get_mut(*session) {
                    facts["updated"] = json!(now);
                }
                state.list_changed();
                answer(200, json!({ "data": { "state": "compacting" } }))
            }
            // Your message `messageID` edited, as a box takes it (`agents.edit-resend`): it and all
            // after it out, the edited words in their place as a new turn, with the files and parts
            // it went with. Nothing says so.
            ("POST", ["kuvo", "agents", "api", "session", session, "edit-resend"]) => {
                if let Some(words) = state.edits_refused.clone() {
                    return answer(409, json!({ "message": words }));
                }
                let body = request.body.clone().unwrap_or(Value::Null);
                let (Some(message), Some(id)) = (body["messageID"].as_str(), body["id"].as_str()) else {
                    return answer(400, json!({ "message": "Say which message to edit." }));
                };
                let text = body["text"].as_str().unwrap_or_default().to_owned();
                if text.trim().is_empty() && body["files"].as_array().is_none_or(Vec::is_empty) {
                    return answer(400, json!({ "message": "Give the edited message." }));
                }
                let session = (*session).to_owned();
                let Some(at) = state.messages.get(&session).and_then(|messages| messages.iter().position(|each| each["id"] == json!(message) && each["type"] == "user")) else {
                    return answer(404, json!({ "message": "That message isn’t in the conversation any more." }));
                };
                let now = state.made.unwrap_or_else(now_ms);
                let original = state.messages[&session][at].clone();
                let mut row = json!({ "type": "user", "id": id, "time": { "created": now }, "text": text, "canEdit": true });
                for field in ["files", "metadata"] {
                    row[field] = if body[field].is_null() { original[field].clone() } else { body[field].clone() };
                }
                if body["metadata"].is_null() && row["metadata"]["kuvo"]["parts"].is_object() {
                    row["metadata"]["kuvo"]["parts"]["words"] = json!(text);
                }
                let messages = state.messages.entry(session.clone()).or_default();
                messages.truncate(at);
                messages.push(row);
                state.running.remove(&session);
                state.bring_back(&session);
                state.emit("session.revert.committed", json!({ "sessionID": session, "to": message }));
                state.list_changed();
                drop(state);
                if self.inner.replies == Replies::Live {
                    self.reply(session, text);
                }
                answer(200, json!({ "data": { "id": id } }))
            }
            ("POST", ["api", "session", session, "model"]) | ("POST", ["kuvo", "agents", "api", "session", session, "model"]) => {
                let session = (*session).to_owned();
                let model = request.body.as_ref().map(|body| body["model"].clone()).unwrap_or(Value::Null);
                state.models.insert(session.clone(), model);
                state.emit("session.model.selected", json!({ "sessionID": session }));
                answer(200, json!({}))
            }
            ("GET", ["kuvo", "sessions", session, "location"]) => {
                if state.agent_sessions.contains(*session) || state.sessions.contains_key(*session) {
                    let place = if state.agent_sessions.contains(*session) { "agents" } else { "engine" };
                    return answer(200, json!({ "place": place, "running": state.running.contains(*session) }));
                }
                // Another computer's, as the setup's lists say it: on that computer, as it stands.
                let peers: Vec<(String, StandIn)> = state.peers.iter().map(|(key, peer)| (key.clone(), peer.clone())).collect();
                let standing = state.setup_standing.clone();
                let behind = state.setup_lists_behind;
                drop(state);
                for (key, peer) in peers {
                    if behind && query(path, "computer") != Some(key.as_str()) { continue; }
                    let (has, name) = { let there = peer.state(); (there.sessions.contains_key(*session), there.name()) };
                    if !has { continue; }
                    let mut on = json!({ "id": key, "name": name, "away": false, "actions": ["open", "manage"] });
                    match standing.get(&key) {
                        Some((_, true)) => on["updating"] = json!(true),
                        Some((since, false)) => {
                            on["away"] = json!(true);
                            on["lastSeen"] = json!(since);
                            on["actions"] = json!([]);
                        }
                        None => {}
                    }
                    return answer(200, json!({ "on": on }));
                }
                answer(404, json!({ "message": "That conversation isn’t there any more." }))
            }
            // Where another computer's runs, asked of it through this box.
            ("GET", ["kuvo", "peer-session", computer, session, "location"]) => {
                let peer = state.peers.get(*computer).cloned();
                let session = (*session).to_owned();
                drop(state);
                match peer {
                    Some(peer) if !peer.state().down => Transport::send(&peer, &Request::get(format!("kuvo/sessions/{session}/location"))),
                    Some(_) => answer(503, json!({ "message": "The conversation’s computer isn’t answering." })),
                    None => answer(404, json!({ "message": "There’s no such computer in this setup." })),
                }
            }
            ("GET", ["api", "session", "active"]) => {
                let active: serde_json::Map<String, Value> = state
                    .running
                    .iter()
                    .map(|session| (session.clone(), state.turns.get(session).map_or_else(|| json!({}), |turn| json!({ "turn": turn }))))
                    .collect();
                answer(200, json!({ "data": active }))
            }
            ("PATCH", ["kuvo", "agents", "api", "session", session, "summarize"]) => {
                let value = request.body.as_ref().and_then(|body| body["value"].as_str()).unwrap();
                let reply = state.summary_replies.get(&((*session).into(), value.into())).cloned()
                    .expect("supply the owner's summary_reply");
                if reply.get("message").is_some() {
                    return answer(400, reply);
                }
                state.summarize.insert((*session).into(), reply["summarize"].clone());
                state.contexts.insert((*session).into(), reply["context"].clone());
                answer(200, json!({ "data": reply }))
            }
            ("GET", ["kuvo", "agents", "api", "session", session]) |
            ("GET", ["api", "session", session]) if state.sessions.contains_key(*session)
                && (!route.starts_with("kuvo/agents/") || state.agent_sessions.contains(*session)) => {
                let mut data = json!({ "id": session });
                if let Some(model) = state.models.get(*session) { data["model"] = model.clone(); }
                if let Some(context) = state.contexts.get(*session) { data["context"] = context.clone(); }
                if let Some(summarize) = state.summarize.get(*session) {
                    data["summarize"] = summarize.clone();
                }
                answer(200, json!({ "data": data }))
            }
            ("GET", ["kuvo", "agents", "api", "session", _]) => answer(404, json!({ "message": "There’s no such session." })),
            ("GET", ["kuvo", "agents", "api", "session", session, "message"]) |
            ("GET", ["api", "session", session, "message"]) if (state.sessions.contains_key(*session)
                    || state.setup_kept.iter().any(|row| row["id"] == *session))
                && (!route.starts_with("kuvo/agents/") || state.unread_before_import.contains(*session) || state.agent_sessions.contains(*session)) => {
                if route.starts_with("kuvo/agents/") && state.unread_before_import.remove(*session) {
                    state.agent_sessions.insert((*session).to_owned());
                }
                let limit: usize = query(path, "limit").and_then(|limit| limit.parse().ok()).unwrap_or(100);
                let bot = state.bots.bots.iter().any(|bot| bot["session"] == *session);
                let mut said = match &state.worded {
                    Some((of, all)) if of == session && state.messages.get(*session).is_some_and(|now| now.len() == all.len()) => pages::page(all, path, limit, !state.before_find, bot),
                    _ => {
                        let mut all = state.messages.get(*session).cloned().unwrap_or_default();
                        word_messages(&mut all);
                        pages::page(&all, path, limit, !state.before_find, bot)
                    }
                };
                if let Some(project) = state.placed.get(*session) {
                    said["project"] = project.clone();
                }
                if let Some(landing) = state.trips.as_ref().and_then(|trips| trips.landing(session)) {
                    said["landing"] = landing.clone();
                }
                answer(200, said)
            }
            // (A route it doesn't have, refused as a box refuses one: bare.)
            _ => answer(404, json!({})),
        }
    }

    /// An answer streamed back as an engine streams one: the run starts, a step reads a file, its
    /// words come a few at a time, the step and the run end.
    fn reply(&self, session: String, words: String) {
        let stand_in = self.clone();
        std::thread::spawn(move || {
            let pause = |ms: u64| std::thread::sleep(Duration::from_millis(ms));
            let step = stand_in.state().id("msg");
            let reply = format!(
                "On it. I read through the code this touches first.\n\nHere's what I'll do for “{}”:\n\n- Find where it's handled today\n- Make the change, with a test that shows it working\n- Run the tests before I say it's done",
                title_from(&words)
            );
            {
                let mut state = stand_in.state();
                state.running.insert(session.clone());
                if let Some(facts) = state.sessions.get_mut(&session) {
                    facts["running"] = json!(true);
                }
                state.list_changed();
                let now = now_ms();
                state.messages.entry(session.clone()).or_default().push(json!({ "type": "assistant", "id": step, "time": { "created": now }, "agent": "build", "content": [] }));
                state.emit("session.execution.started", json!({ "sessionID": session }));
                state.emit("session.step.started", json!({ "sessionID": session, "assistantMessageID": step, "started": now }));
            }
            pause(600);
            {
                let mut state = stand_in.state();
                if let Some(found) = state.messages.get_mut(&session).and_then(|messages| messages.iter_mut().rev().find(|message| message["id"] == json!(step)))
                    && let Some(content) = found["content"].as_array_mut()
                {
                    content.push(tool("call_live", "read", "completed", json!({ "filePath": "README.md" })));
                }
                state.emit("session.tool.called", json!({ "sessionID": session, "assistantMessageID": step }));
                state.emit("session.text.started", json!({ "sessionID": session, "assistantMessageID": step, "ordinal": 0 }));
            }
            for piece in reply.split_inclusive(' ') {
                pause(45);
                if !stand_in.state().running.contains(&session) {
                    break;
                }
                stand_in.emit("session.text.delta", json!({ "sessionID": session, "assistantMessageID": step, "ordinal": 0, "delta": piece }));
            }
            let mut state = stand_in.state();
            let now = now_ms();
            if let Some(found) = state.messages.get_mut(&session).and_then(|messages| messages.iter_mut().rev().find(|message| message["id"] == json!(step))) {
                if let Some(content) = found["content"].as_array_mut() {
                    content.push(json!({ "type": "text", "text": reply }));
                }
                found["time"]["completed"] = json!(now);
                found["finish"] = json!("stop");
            }
            state.emit("session.text.ended", json!({ "sessionID": session, "assistantMessageID": step, "ordinal": 0, "text": reply }));
            state.emit("session.step.ended", json!({ "sessionID": session, "assistantMessageID": step, "finish": "stop" }));
            let idle = state.id("msg");
            state.messages.entry(session.clone()).or_default().push(json!({ "type": "idle", "id": idle, "time": { "created": now }, "outcome": "succeeded" }));
            state.running.remove(&session);
            if state.pending_compacts.remove(&session) {
                let compact_id = state.id("msg");
                state.emit("session.compaction.started", json!({ "sessionID": session, "reason": "manual" }));
                state.messages.entry(session.clone()).or_default().push(json!({
                    "type": "compaction", "id": compact_id, "time": { "created": now, "completed": now },
                    "status": "completed", "title": "Conversation summarized", "reason": "manual", "summary": "Kept the decisions and current work for the next turn."
                }));
                state.emit("session.compaction.ended", json!({ "sessionID": session }));
                let compact_idle = state.id("msg");
                state.messages.entry(session.clone()).or_default().push(json!({ "type": "idle", "id": compact_idle, "time": { "created": now }, "outcome": "succeeded" }));
            }
            if let Some(facts) = state.sessions.get_mut(&session) {
                facts["running"] = json!(false);
                facts["updated"] = json!(now);
            }
            state.list_changed();
            state.emit("session.execution.succeeded", json!({ "sessionID": session }));
        });
    }
}

/// What a message says, as the box's search reads it: your words, the agent's text.
fn said_in(message: &Value) -> Vec<String> {
    let mut said: Vec<String> = message["text"].as_str().map(str::to_owned).into_iter().collect();
    for block in message["content"].as_array().into_iter().flatten() {
        if block["type"] == "text"
            && let Some(text) = block["text"].as_str()
        {
            said.push(text.to_owned());
        }
    }
    said
}

/// A line's worth of `text` around where `wanted` is.
fn snippet(text: &str, wanted: &str) -> String {
    let flat = text.replace(['*', '`'], "").split_whitespace().collect::<Vec<_>>().join(" ");
    let at = flat.to_lowercase().find(wanted).unwrap_or(0);
    let start = flat.get(..at).unwrap_or("").char_indices().rev().nth(40).map_or(0, |(ix, _)| ix);
    let rest: String = flat[start..].chars().take(110).collect();
    if start > 0 { format!("…{rest}") } else { rest }
}

/// A new session's title, from its first words (the box asks a model for one; the stand-in cuts).
fn title_from(words: &str) -> String {
    let line = words.lines().next().unwrap_or("").trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    if title.is_empty() { "New session".into() } else { title }
}

/// A terminal's socket on the stand-in, as the app sends on it: what's typed is kept for a test to
/// read, and echoed back where it answers live (the app's `--stand-in`), as a shell would.
struct Shell {
    stand_in: StandIn,
    id: String,
}

impl SocketOut for Shell {
    fn send_text(&self, text: &str) -> Result<()> {
        let live = self.stand_in.inner.replies == Replies::Live;
        let mut state = self.stand_in.state();
        let Some(pty) = state.terminals.get(&self.id).filter(|pty| pty.socket.is_some()) else {
            return Err(kuvo_box::Error::Unreachable("The connection closed.".into()));
        };
        pty.typed.push(text.to_owned());
        if live {
            let echoed = text.replace('\r', "\r\n").replace('\u{7f}', "\u{8} \u{8}");
            pty.printed.extend_from_slice(echoed.as_bytes());
            if let Some(socket) = &pty.socket {
                let _ = socket.send_blocking(SocketMessage::Text(echoed.into_bytes()));
            }
        }
        Ok(())
    }

    fn close(&self) {
        let mut state = self.stand_in.state();
        if let Some(pty) = state.terminals.get(&self.id) {
            pty.closed = true;
            if let Some(socket) = pty.socket.take() {
                let _ = socket.send_blocking(SocketMessage::Ended(None));
            }
        }
    }
}

/// Its browser's socket, as the app sends on it: each command kept for a test to read, and those with
/// an id answered.
struct Viewer {
    stand_in: StandIn,
}

impl SocketOut for Viewer {
    fn send_text(&self, text: &str) -> Result<()> {
        let mut state = self.stand_in.state();
        if state.browser.socket.is_none() {
            return Err(kuvo_box::Error::Unreachable("The connection closed.".into()));
        }
        state.browser.heard(text);
        Ok(())
    }

    fn close(&self) {
        let mut state = self.stand_in.state();
        state.browser.closed = true;
        if let Some(socket) = state.browser.socket.take() {
            let _ = socket.send_blocking(SocketMessage::Ended(None));
        }
    }
}

impl Transport for StandIn {
    fn refresh(&self) -> u64 {
        self.state().generation
    }

    fn runs(&self) -> bool {
        !self.state().stopped
    }

    fn answers(&self) -> bool {
        !self.state().hung
    }

    fn later(&self, request: &Request) -> Option<async_channel::Receiver<Result<Response>>> {
        self.tab_later(request)
    }

    fn send(&self, request: &Request) -> Result<Response> {
        if self.state().stopped {
            return Err(kuvo_box::Error::NotRunning("Kuvo on this Mac isn't running.".into()));
        }
        if self.state().down {
            return Err(kuvo_box::Error::Unreachable("ssh: connect to host 192.168.1.101 port 22: No route to host".into()));
        }
        self.answers_asleep()?;
        if let Some(answer) = kuvo_box::line::by_routes::send(request) {
            return answer;
        }
        if let Some(woken) = self.wakes_by_route(request) {
            return Ok(woken);
        }
        let held = self.held();
        if let Some(strict) = held {
            contract::request(request, strict);
        }
        let answer = self.tabs_route(request).unwrap_or_else(|| self.route(request)).map(|response| self.worded(request, response));
        if let (Some(strict), Ok(response)) = (held, &answer) {
            contract::answer(request, response, strict);
        }
        answer
    }

    /// It stands in for this computer's own box, unless a test says it's another's.
    fn here(&self) -> bool {
        !self.state().elsewhere
    }

    fn peer(&self, key: &str) -> Option<Arc<dyn Transport>> {
        let peer = self.peer_box(key)?;
        let mut state = peer.state();
        if let Some(transport) = state.transport.upgrade() {
            return Some(transport);
        }
        let transport = Arc::new(peer.clone());
        state.transport = Arc::downgrade(&transport);
        Some(transport)
    }

    fn asleep(&self) -> bool {
        self.is_asleep()
    }

    fn rented(&self, key: &str) -> bool {
        self.rents(key)
    }

    fn waking(&self) -> bool {
        self.is_waking()
    }

    fn wake(&self) -> Option<kuvo_box::boxes::Wake> {
        self.wake_for_work()
    }

    /// A terminal's socket, as its engine opens one: what its shell printed so far first.
    fn socket(&self, request: &Request) -> Result<Socket> {
        self.answers_asleep()?;
        let mut state = self.state();
        state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
        if state.down {
            return Err(kuvo_box::Error::Unreachable("The computer is away.".into()));
        }
        if let Some(why) = state.terminals.not_here.clone() {
            return Err(kuvo_box::transport::sockets_not_here(why));
        }
        if request.route() == "kuvo/browser/view" {
            // A Mac's box has no live view; a machine's opens it on its keeper, where that runs.
            if !state.elsewhere {
                let said = json!({ "message": browser::NO_VIEW_ON_MAC }).to_string();
                return Err(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(404, said.as_bytes())));
            }
            if let Some((status, words)) = &state.browser.refused {
                let said = json!({ "message": words }).to_string();
                return Err(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(*status, said.as_bytes())));
            }
            if !state.browser.running {
                let said = json!({ "message": format!("connect ENOENT {HOME}/.kuvo-code/run/browser.sock") }).to_string();
                return Err(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(502, said.as_bytes())));
            }
            let incoming = state.browser.open();
            return Ok(Socket { incoming, outgoing: Arc::new(Viewer { stand_in: self.clone() }) });
        }
        let id = request.route().strip_prefix("api/pty/").and_then(|rest| rest.strip_suffix("/connect")).map(decoded).unwrap_or_default();
        let Some(pty) = state.terminals.get(&id).filter(|pty| pty.info["status"] == "running") else {
            let said = json!({ "message": "That terminal isn’t there any more." }).to_string();
            return Err(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(404, said.as_bytes())));
        };
        let (sender, incoming) = async_channel::unbounded();
        if !pty.printed.is_empty() {
            let _ = sender.send_blocking(SocketMessage::Text(pty.printed.clone()));
        }
        // (The engine's note on where its output had got to.)
        let _ = sender.send_blocking(SocketMessage::Binary(format!("\0{{\"cursor\":{}}}", pty.printed.len()).into_bytes()));
        pty.socket = Some(sender);
        pty.closed = false;
        Ok(Socket { incoming, outgoing: Arc::new(Shell { stand_in: self.clone(), id }) })
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        self.answers_asleep()?;
        let held = self.held();
        if let Some(strict) = held {
            contract::request(request, strict);
        }
        let opened = self.open_route(request, hold).map(|stream| self.worded_lines(request, stream));
        let Some(strict) = held else { return opened };
        opened.map(|stream| contract::stream(request, stream, strict))
    }

    fn streams(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        let state = self.state();
        if state.elsewhere { state.name() } else { NAME.into() }
    }
}

impl StandIn {
    /// An answer with the words its box puts beside its sizes and times.
    fn worded(&self, request: &Request, mut response: Response) -> Response {
        let json = response.content_type.as_deref().is_some_and(|kind| kind.contains("json"));
        if request.method == "GET" && response.status < 300 && json && let Ok(mut value) = serde_json::from_slice::<Value>(&response.body) {
            let (now, unworded, mixed) = { let state = self.state(); (state.made.unwrap_or_else(now_ms), state.bots_unworded, state.bots.mixed_materials) };
            worded::word(request.route(), &mut value, now);
            if mixed {
                bots::mix_materials(&mut value);
            }
            if unworded {
                worded::unword_bots(request.route(), &mut value);
            }
            response.body = value.to_string().into_bytes();
        }
        response
    }

    /// A followed route's lines (or events), each with the words its box puts beside its sizes and
    /// times.
    fn worded_lines(&self, request: &Request, stream: Stream) -> Stream {
        let Stream { status, content_type, reader, closer } = stream;
        if status >= 300 {
            return Stream { status, content_type, reader, closer };
        }
        let (route, now, unworded, mixed) = { let state = self.state(); (request.route().to_owned(), state.made.unwrap_or_else(now_ms), state.bots_unworded, state.bots.mixed_materials) };
        let reader = Box::new(worded::Lines::new(reader, move |value: &mut Value| {
            worded::word(&route, value, now);
            if mixed {
                bots::mix_materials(value);
            }
            if unworded {
                worded::unword_bots(&route, value);
            }
        }));
        Stream { status, content_type, reader, closer }
    }

    /// A followed route, answered as a box answers it.
    fn open_route(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        // The one line, carrying the routes below as a box's does.
        if self.state().down && request.route() == "kuvo/line" {
            return Err(kuvo_box::Error::Unreachable("The computer is away.".into()));
        }
        let me = self.clone();
        if let Some(line) = kuvo_box::line::by_routes::open(request, hold, Arc::new(move |request: &Request, hold: &dyn Fn(Closer) -> bool| me.open(request, hold))) {
            return line;
        }
        let route = request.route();
        // A conversation's asks or queue, followed: as it is now, then a line as it changes.
        let parts: Vec<&str> = route.split('/').collect();
        // Another computer's conversation followed through this box: as that computer says it.
        if let ["kuvo", "peer-session", computer, session, what @ ("events" | "asks" | "queue" | "suggestion"), rest @ ..] = parts.as_slice()
            && (*what == "events" && rest.is_empty() || *what != "events" && rest == ["events"])
            && let Some(peer) = self.peer_box(computer)
        {
            self.state().seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
            let there = if *what == "events" { "api/event".to_owned() } else { format!("kuvo/sessions/{session}/{what}/events") };
            return peer.open(&Request::get(there), hold);
        }
        // (One from before there were suggestions has no such route.)
        let older = self.state().no_suggestions;
        if let ["kuvo", "sessions", _, "suggestion", "events"] = parts.as_slice() && older {
            self.state().seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
            return Ok(Stream { status: 404, content_type: Some("application/json".into()), reader: Box::new(std::io::Cursor::new(json!({ "message": "Not found." }).to_string().into_bytes())), closer: Closer::nothing() });
        }
        if route == "kuvo/project-starts/events" && self.state().projects_closed {
            self.state().seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
            return Ok(Stream { status: 403, content_type: Some("application/json".into()), reader: Box::new(std::io::Cursor::new(json!({ "message": "That isn't available over the link." }).to_string().into_bytes())), closer: Closer::nothing() });
        }
        let output_session = (route == "kuvo/setup/outputs/events").then(|| query(&request.path, "session").map(decoded)).flatten();
        let folder = query(&request.path, "folder").map(decoded);
        let followed = match parts.as_slice() {
            ["kuvo", "bot-import", "run", "events"] if self.state().bot_import.on => Some(("", Followed::BotImport)),
            ["kuvo", "project-starts", "events"] => folder.as_deref().map(|folder| (folder,Followed::ProjectStarts)),
            ["kuvo", "project-starts", "saved", "events"] => Some(("",Followed::ProjectChoices)),
            ["kuvo", "sessions", session, "asks", "events"] => Some((*session, Followed::Asks)),
            ["kuvo", "sessions", session, "suggestion", "events"] => Some((*session, Followed::Suggestion)),
            ["kuvo", "sessions", session, "queue" | "delivery", "events"] => Some((*session, Followed::Queue)),
            ["kuvo", "setup", "outputs", "events"] => output_session.as_deref().map(|session| (session, if query(&request.path, "kind") == Some("picture") { Followed::OutputPictures } else { Followed::Outputs })),
            ["kuvo", "wakes", session, "events"] => {
                if self.state().down {
                    return Err(kuvo_box::Error::Unreachable("The computer is away.".into()));
                }
                Some((*session, Followed::Wakes))
            }
            _ => None,
        };
        if let Some((session, what)) = followed {
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                let _ = sender.send(state.followed(session, what));
                state.followers.insert(id, (session.to_owned(), what, sender));
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        // A folder's changed files, followed: as they are now, then a line as they change.
        if route == "kuvo/git/files/events" {
            let directory = query(&request.path, "directory").map(decoded).unwrap_or_default();
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                if let Some(git) = state.git.as_ref() {
                    let _ = sender.send(git.files(&directory).to_string());
                }
                state.git_followers.insert(id, (directory, sender));
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).git_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        // Accounts on all your computers, followed: as it is now, then a line as it changes.
        if route == "kuvo/settings/every-account/events" && !self.state().down && let Some(page) = self.every_account() {
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                let _ = sender.send(page.to_string());
                state.accounts_followers.insert(id, sender);
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).accounts_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        if route == "kuvo/marketplace/turned/events" {
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                let _ = sender.send(json!({ "n": state.marketplace.turns }).to_string());
                state.marketplace.turn_followers.insert(id, sender);
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).marketplace.turn_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        if route == "kuvo/bots/events" {
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                if state.bots.down {
                    drop(state);
                    return self.open(&Request::get("kuvo/bots"), hold);
                }
                let State { bots, marketplace, .. } = &mut *state;
                if let Some((200, list)) = bots.answer("GET", "kuvo/bots", &|_| None, &Value::Null, &[], marketplace, 0.) {
                    let _ = sender.send(list.to_string());
                }
                let id = state.next;
                state.next += 1;
                state.bots_followers.insert(id, sender);
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).bots_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        // What waits on you, or your computers, followed: as it is now, then a line as it changes.
        if let Some(once) = route.strip_suffix("/events").filter(|once| matches!(*once, "kuvo/waiting" | "kuvo/setup/waiting/counts" | "kuvo/computers" | "kuvo/agents/api/kuvo/limits")) {
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                if once == "kuvo/agents/api/kuvo/limits" {
                    let _ = sender.send("{}".into());
                    state.usage_followers.insert(id, sender);
                } else {
                    // (Counts it can't say now aren't a line of counts.)
                    if let Some((status, now)) = state.area("GET", once)
                        && (status == 200 || !matches!(once, "kuvo/waiting" | "kuvo/setup/waiting/counts"))
                    {
                        let _ = sender.send(now.to_string());
                    }
                    if matches!(once, "kuvo/waiting" | "kuvo/setup/waiting/counts") { state.waits.insert(id, sender) } else { state.computers.insert(id, sender) };
                }
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                let mut state = inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                state.waits.remove(&id);
                state.computers.remove(&id);
                state.usage_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        if let ["kuvo", "work", "background", session, "events"] = route.split('/').collect::<Vec<_>>().as_slice() {
            let session = decoded(session);
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                let _ = sender.send(state.background_of(&session).to_string());
                state.work_bars.session_followers.insert(id, (session, sender));
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                let mut state = inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                state.work_bars.session_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        // The Library, followed: as its query lists it now, then again as something's removed.
        if route == "kuvo/setup/library/events" {
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                let made = state.made.unwrap_or_else(now_ms);
                let _ = sender.send(state.library.now_line(&request.path, made));
                state.library.followers.insert(id, (request.path.clone(), sender));
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).library.followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        if matches!(route, "kuvo/work/background/events" | "kuvo/work/events") {
            let background = route == "kuvo/work/background/events";
            let (sender, receiver) = channel();
            let id = {
                let mut state = self.state();
                state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
                let id = state.next;
                state.next += 1;
                let bars = &mut state.work_bars;
                if background {
                    let _ = sender.send(bars.counts().to_string());
                    bars.followers.insert(id, sender);
                } else {
                    let _ = sender.send(json!({ "changed": bars.work_changed }).to_string());
                    bars.work_followers.insert(id, sender);
                }
                id
            };
            let inner = self.inner.clone();
            let closer = Closer::new(move || {
                let mut state = inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                state.work_bars.followers.remove(&id);
                state.work_bars.work_followers.remove(&id);
            });
            if !hold(closer.clone()) {
                closer.close();
            }
            return Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: false }), closer });
        }
        let lists = route == "kuvo/sessions/list/events";
        if !lists && !matches!(route, "api/event" | "kuvo/agents/api/event") {
            let response = self.tabs_route(request).unwrap_or_else(|| self.route(request))?;
            return Ok(Stream { status: response.status, content_type: response.content_type, reader: Box::new(std::io::Cursor::new(response.body)), closer: Closer::nothing() });
        }
        let (sender, receiver) = channel();
        let id = {
            let mut state = self.state();
            state.seen.push(Seen { method: request.method.clone(), path: request.path.clone(), body: None });
            let id = state.next;
            state.next += 1;
            if lists {
                if state.sessions_down {
                    drop(state);
                    return self.open(&Request::get("kuvo/sessions/list"), hold);
                }
                // The list now, then a line for each change.
                let _ = sender.send(state.line(true).to_string());
                state.lists.insert(id, sender);
            } else {
                state.events.insert(id, sender);
            }
            id
        };
        let inner = self.inner.clone();
        let closer = Closer::new(move || {
            let mut state = inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.lists.remove(&id);
            state.events.remove(&id);
        });
        if !hold(closer.clone()) {
            closer.close();
        }
        let content_type = if lists { "application/x-ndjson" } else { "text/event-stream" };
        Ok(Stream { status: 200, content_type: Some(content_type.into()), reader: Box::new(Pieces { receiver, piece: Vec::new(), at: 0, sse: !lists }), closer })
    }
}

/// A changelog's versions from 0.8.0 on, as the box answers them.
fn news_of(changelog: &str) -> Value {
    let releases = kuvo_protocol::news::releases(changelog.split("\n## 0.7.").next().unwrap_or_default());
    json!({ "version": releases[0].version, "highlights": releases[0].new, "releases": releases })
}

#[cfg(test)]
mod compact_tests {
    use super::*;

    #[test]
    fn compact_waits_mid_turn_and_completes_at_rest() {
        let stand_in = StandIn::new(Replies::Never);
        let (sender, receiver) = channel();
        stand_in.state().events.insert(999, sender);

        // Mid-turn (`ses_signup` is running): /compact queues once and returns state: "waiting" without appending a completed row.
        let before = stand_in.state().messages["ses_signup"].len();
        let first = stand_in.route(&Request::post("api/session/ses_signup/compact", json!({}))).unwrap();
        assert_eq!(first.status, 200);
        assert_eq!(serde_json::from_slice::<Value>(&first.body).unwrap(), json!({ "data": { "state": "waiting" } }));
        assert_eq!(stand_in.state().messages["ses_signup"].len(), before);
        assert!(stand_in.state().pending_compacts.contains("ses_signup"));
        let enqueued: Value = serde_json::from_str(&receiver.try_recv().unwrap()).unwrap();
        assert_eq!(enqueued["type"], "session.inbox.enqueued");
        assert_eq!(enqueued["data"]["item"]["type"], "compaction");

        // Asking twice while waiting stays a single queued compaction.
        let second = stand_in.route(&Request::post("kuvo/agents/api/session/ses_signup/compact", json!({}))).unwrap();
        assert_eq!(second.status, 200);
        assert_eq!(serde_json::from_slice::<Value>(&second.body).unwrap(), json!({ "data": { "state": "waiting" } }));
        assert!(receiver.try_recv().is_err());

        // Stopping the session drops the pending compaction.
        stand_in.route(&Request::post("kuvo/sessions/ses_signup/stop", json!({}))).unwrap();
        assert!(!stand_in.state().pending_compacts.contains("ses_signup"));
        let _interrupted = receiver.try_recv().unwrap();

        // At rest (`ses_recipes` is idle): /compact emits started/ended and appends a completed row.
        let before_idle = stand_in.state().messages["ses_recipes"].len();
        let at_rest = stand_in.route(&Request::post("api/session/ses_recipes/compact", json!({}))).unwrap();
        assert_eq!(at_rest.status, 200);
        assert_eq!(serde_json::from_slice::<Value>(&at_rest.body).unwrap(), json!({ "data": { "state": "compacting" } }));
        assert_eq!(stand_in.state().messages["ses_recipes"].len(), before_idle + 1);
        assert_eq!(stand_in.state().messages["ses_recipes"].last().unwrap()["type"], "compaction");
        assert_eq!(stand_in.state().messages["ses_recipes"].last().unwrap()["status"], "completed");
        let started: Value = serde_json::from_str(&receiver.try_recv().unwrap()).unwrap();
        let ended: Value = serde_json::from_str(&receiver.try_recv().unwrap()).unwrap();
        assert_eq!(started["type"], "session.compaction.started");
        assert_eq!(ended["type"], "session.compaction.ended");
    }

    #[test]
    fn compact_refuses_subagents_empty_sessions_and_down_engines() {
        let stand_in = StandIn::new(Replies::Never);
        assert_eq!(stand_in.route(&Request::post("api/session/missing/compact", json!({}))).unwrap().status, 404);
        assert_eq!(stand_in.route(&Request::post("api/session/ses_sub/compact", json!({}))).unwrap().status, 400);

        // Newly created empty session refuses /compact with 400.
        let started = stand_in.route(&Request::post("kuvo/sessions", json!({}))).unwrap();
        let new_id = serde_json::from_slice::<Value>(&started.body).unwrap()["session"].as_str().unwrap().to_owned();
        assert_eq!(stand_in.route(&Request::post(format!("api/session/{new_id}/compact"), json!({}))).unwrap().status, 400);

        stand_in.fail_sends();
        assert_eq!(stand_in.route(&Request::post("api/session/ses_recipes/compact", json!({}))).unwrap().status, 503);
    }
}
