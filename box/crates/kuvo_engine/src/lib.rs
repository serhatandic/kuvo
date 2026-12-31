//! The resident's on-demand OpenCode and its API passthrough.

#[macro_use]
extern crate kuvo_log;

mod active_tool;
mod agent_models;
mod agent_sessions;
mod api;
mod asks;
mod attachment_retention;
mod attachment_uses;
mod attachments;
mod consent;
mod context;
mod conversation;
mod delivery;
mod disk;
mod ended_sign_ins;
mod legacy_sign_ins;
mod external_asks;
mod how_it_ended;
pub mod turn_origin;
mod launch;
mod led_session;
pub mod logs;
pub mod mask;
mod lifetime;
mod model_preferences;
mod model_refresh;
pub mod model_name;
pub mod session_provider;
mod models;
pub use models::signed;
pub use queue::sign_in::{Plan as WaitingPlan, PlanAttempt, SignInNotice};
pub use models::elsewhere::OtherModels;
mod naming;
pub use naming::{Kind as MentionKind, Name as MentionName};
mod notes;
pub mod old_seat;
pub mod preview;
mod open_sessions;
mod opencode_server;
mod opening;
mod ownership;
mod parts;
pub use parts::parts_metadata;
mod plan_meters;
mod project_places;
mod proxy;
mod queue;
mod raw_prompts;
mod read;
mod receipt_index;
mod find;
mod receipts;
mod search;
mod search_words;
pub mod search_copy;
mod send;
mod send_result;
mod session_list;
mod session_move;
mod sessions;
mod start_session;
mod submissions;
mod transcript;
mod turns;
mod typed;
mod waiting;
mod bot_port;
mod wake_port;
mod worktree_notes;

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_sessions_page as page, post_kuvo_engine_restart as restart,
    post_kuvo_engine_start as start,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};

pub const FEATURES: &[&str] = &[
    // A Kuvo `send_message` step says how it went (`sendResult`), on its step as it's read.
    SEND_RESULT_FEATURE,
    "models.speed",
    "models.starred",
    session_move::REFUSAL_REASON_FEATURE,
    "search",
    // The Work Queue by number and words from this computer's own copy (`kuvo/setup/find`), and
    // brief answers from `kuvo/setup/search` (`brief=1`).
    "search.names",
    "search.setup",
    "sessions.models",
    "sessions.move",
    "sessions.pull",
    // A conversation's side chats are sessions of their own beside it (`kuvo/sessions/:id/sides`).
    "sessions.side",
    "typed",
    "typed.draft",
    "typed.delivery",
    delivery::files::FEATURE,
    "typed.submission-recovery",
];

pub use active_tool::{ActiveTool, AnswerWords, QueueToolOrigin, StartedComputer, StartedSession, ToolApproval, ToolApproved};
pub use send_result::{SEND_RESULT_FEATURE, SendOutcome, SendResult};
pub use agent_models::{
    AgentCatalog, AgentModel, AgentModelSource, CapInForce, CatalogRead, EarlyVersion, ModelAccount, PlanAccount, PlanCap,
    PlanMeter, PlanReading,
};
pub use conversation::bot_turns::LiveTurn;
pub use conversation::activity::{ActivityChanges, GroupActivity, EVENT as ACTIVITY_CHANGED};
pub use agent_sessions::{
    AgentAsk, AgentCall, AgentDecided, AgentEdit, AgentEvent, AgentEventHub, AgentEvents, AgentLineEdit,
    AgentLinePrompt, AgentListedRow, AgentListingRead, AgentPrompt, NotHeard,
    AgentSessionPatch,
    AgentSessionRead, AgentSessionRow, AgentSessionSource, AgentTakeBack, AgentWaiting,
    HeardUntil, LineGate, MessageScan, MessageVisitor, PartGate, Scanned, NewAgentSession, PlanLimitContext, TurnEnds, TurnEndsRead,
};
pub use find::{Finding, Found, Place};
pub use sessions::SIDE_OF;
pub use attachments::{attachment_name, shared_attachment};
pub use delivery::files::BringsFiles;
pub use attachment_retention::{AttachmentRead, AttachmentSource, AttachmentVisitor};
pub use asks::ask_reason;
pub use external_asks::{
    ProposalPress, AskResult, ExternalAsk, ExternalAskKind, ExternalAsks, ExternalCard, ExternalDecision,
    ExternalReply, ExternalWaiting,
};
pub use agent_sessions::SwitchWaits;
pub use led_session::{AfterSwitch, FirstWaiting, LedQueue, PickedModel, Resumed, same_agent};
pub use launch::native_sign_in_environment;
pub use lifetime::{Engine, EngineEvent, State};
pub use project_places::{LeftBehind, Placed, ProjectPlaces, ProjectTrip, ProjectTrips, TripPreview, VisitingProject};
pub use queue::{StoppedBy, WorkStopped, WorkStops, sending_offer};
pub use read::Read;
pub use queue::limit::{LimitResume, limit_reached, reset_time, resets_in, when as moment_words};
pub use model_preferences::{ModelStar, ModelStarSource, StarSave};
pub use models::{EngineModels, ModelSpeed, OfferedModels, SettingsModel, SignInFiles, is_search_integration};
pub use notes::NoteEdits;
pub use opencode_server::{OpenCodeServer, Opens, Requests, SERVER_EXITED, ServerUse};
pub use ownership::{
    ComputerKey, DeviceAccess, OWNER_REQUESTS, OwnedReply, OwnedRequest, OwnerAction, OwnerMail,
    OwnerScope, OwnerWriteHere, PeerReply, SessionOwner, SessionOwnership, SessionWriteForward, Submitter, Unanswered,
};
pub use submissions::intent as submission_intent;
pub use search::{
    PeerSearch, SearchAvailability, SearchComputer, SearchFound, SearchPeer, SearchPeers, SearchResult, words_around,
};
pub use session_list::{
    bots_own,
    Beside,
    Activity, ActivityState, ArchiveRevision, ListedRow, LocalSessions, PullFolders, PullUpdate, Revision,
    SessionCatalog, rows::Rows,
};
pub use session_move::{
    AgentMove, MoveNext, LetterDelivery, LetterDeliveryError, LetterReport, RunningStep, LetterPrompt, LetterText, LetterTiming, MoveEngineError,
};
pub use start_session::{
    GroupLeader, ParentLead, Permission as SessionPermission, RemoteLead, StartStep, StartSteps, asks_with_its_tool,
    letter_hint, project_named, reports_to, session_note, started_by,
};
pub use typed::from_persons_app;
pub use transcript::{TranscriptError, TranscriptScope, folded};
pub use waiting::{PeerWaiting, QueueItems, queue_item_waits};
pub use bot_port::BotEngine;
pub use wake_port::{AskTurn, BoxMessage, LateAnswer, Delivered as WakeDelivered, SESSION_NEWS_FROM, SessionNews, Unreachable, WAKE_MARKER, WakeEngine, routine_at};
pub use worktree_notes::{WorktreeConversation, WorktreeGit, WorktreeUse, mark, new_mark, set_mark};

impl Engine {
    pub fn register(&self, routes: &mut Registry) -> LocalSessions {
        self.register_with_merged_pages(routes, |_, _, _, _| None)
    }

    pub fn register_with_merged_pages(
        &self,
        routes: &mut Registry,
        merged_page: impl Fn(&str, usize, u32, Beside) -> Option<page::Status200> + Send + Sync + 'static,
    ) -> LocalSessions {
        let list = LocalSessions::start(self.clone());
        session_list::register(list.clone(), routes, merged_page);
        asks::register(self, list.clone(), routes);
        waiting::register(self, list.clone(), routes);
        parts::register(routes);
        model_preferences::register(self, routes);
        model_refresh::register(self, routes);
        ended_sign_ins::register(self, routes);
        models::register(self, list.clone(), routes);
        search::register(self, routes);
        queue::register(self, routes);
        queue::edit::register(self, list.clone(), routes);
        send::register(self, list.clone(), routes);
        sessions::register(self, list.clone(), routes);
        read::register(self, list.clone(), routes);
        start_session::register(self, list.clone(), routes);
        typed::register(self, list.clone(), routes);
        let delivery = delivery::register(self, list.clone(), routes);
        submissions::register(self, list.clone(), delivery, routes);
        let engine = self.clone();
        routes.engine(move |request, cancel| proxy::http(engine.clone(), request, cancel));

        let engine = self.clone();
        routes.register::<start::Spec, _, _>(Access::Any, move |_| {
            let engine = engine.clone();
            async move {
                if kuvo_os::mac_box::mac_home(&engine.home) {
                    return Err(Refusal::json(StatusCode::NOT_FOUND, serde_json::json!({})));
                }
                engine
                    .control(lifetime::Control::Start)
                    .await
                    .map_err(control_refusal)?;
                Ok(RouteReply::json::<202>(start::Status202 {}))
            }
        });

        let engine = self.clone();
        routes.register::<restart::Spec, _, _>(Access::Any, move |_| {
            let engine = engine.clone();
            async move {
                engine
                    .control(lifetime::Control::Restart)
                    .await
                    .map_err(control_refusal)?;
                Ok(RouteReply::json::<202>(restart::Status202 {}))
            }
        });
        list
    }
}

fn control_refusal(message: &'static str) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, message)
}

fn query(path: &str, key: &str) -> Option<String> {
    let (_, query) = path.split_once('?')?;
    let parsed = reqwest::Url::parse(&format!("http://localhost/?{query}")).ok()?;
    parsed
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}
