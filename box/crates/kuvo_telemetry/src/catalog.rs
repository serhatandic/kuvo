//! The published list of events: the one place an event or property can be named. The sender
//! checks every event against it, and `docs/telemetry.md` is written from it.

use serde_json::{Map, Value};

use crate::values::{
    Commit, Count, Domain, Frames, Kind, List, Mb, Minutes, Model, Ms, Percent, Prop, Seconds,
    Tokens, Usd, Version, Weeks, words,
};

/// The version of this list for each surface; it goes up when an event's meaning changes.
pub(crate) const BOX_SCHEMA: u64 = 1;
pub(crate) const DESKTOP_SCHEMA: u64 = 1;

words! {
    Surface { Box = "box", Desktop = "desktop" }
    Os { Mac = "macos", Linux = "linux", Wsl = "wsl", Windows = "windows" }
    Cpu { Arm64 = "arm64", X86_64 = "x86_64", Other = "other" }
    Agent {
        Claude = "claude", Codex = "codex", Cursor = "cursor", Grok = "grok",
        Antigravity = "antigravity", OpenCode = "opencode",
    }
    Provider {
        Anthropic = "anthropic", OpenAi = "openai", Google = "google", Xai = "xai",
        Cursor = "cursor", OpenCode = "opencode", DeepSeek = "deepseek", OpenRouter = "openrouter",
        Mistral = "mistral", Groq = "groq", Bedrock = "amazon_bedrock", Azure = "azure",
        Copilot = "github_copilot", Moonshot = "moonshot", Zai = "zai", Alibaba = "alibaba",
        Ollama = "ollama", LmStudio = "lmstudio", Custom = "custom", Other = "other",
    }
    StartedBy { User = "user", Bot = "bot", WakeUp = "wake_up", Agent = "agent", Continuation = "continuation" }
    TurnEnd {
        Completed = "completed", Failed = "failed", Cancelled = "cancelled",
        Interrupted = "interrupted",
    }
    /// Why a turn failed, from what Kuvo already knows of it: never its words.
    Cause {
        SignedOut = "signed_out", AuthExpired = "auth_expired", AuthRefused = "auth_refused",
        PermissionDenied = "permission_denied", ModelNotFound = "model_not_found",
        ModelUnavailable = "model_unavailable", RateLimited = "rate_limited",
        PlanLimit = "plan_limit", OutOfCredit = "out_of_credit", ContextTooLong = "context_too_long",
        Overloaded = "overloaded", ProviderError = "provider_error", BadRequest = "bad_request",
        ContentFiltered = "content_filtered", Network = "network", Timeout = "timeout",
        ToolFailed = "tool_failed", AgentExited = "agent_exited",
        AgentMissing = "agent_missing", AgentStartFailed = "agent_start_failed",
        EngineFailed = "engine_failed", FolderMissing = "folder_missing", DiskFull = "disk_full",
        Protocol = "protocol", Other = "other",
    }
    ToolKind {
        Read = "read", Edit = "edit", Write = "write", Shell = "shell", Search = "search",
        List = "list", WebFetch = "web_fetch", WebSearch = "web_search", Browser = "browser",
        Mcp = "mcp", Subagent = "subagent", Todo = "todo", Ask = "ask", Plan = "plan",
        Notebook = "notebook", Image = "image", Kuvo = "kuvo", Other = "other",
    }
    AskKind { Question = "question", Permission = "permission" }
    AskOutcome { Answered = "answered", Cancelled = "cancelled" }
    Decision { Once = "once", Always = "always", Reject = "reject" }
    DecidedBy { User = "user", Rule = "rule" }
    SignInStep {
        Started = "started", Succeeded = "succeeded", Failed = "failed", SignedOut = "signed_out",
    }
    SignInMethod { Browser = "browser", DeviceCode = "device_code", ApiKey = "api_key" }
    Plan { Subscription = "subscription", ApiKey = "api_key" }
    LimitScope { Provider = "provider", Model = "model" }
    LimitChoice { SwitchedModel = "switched_model", SwitchedAgent = "switched_agent", Waited = "waited" }
    Trigger { Auto = "auto", Manual = "manual" }
    TaskStatus { Completed = "completed", Failed = "failed", Cancelled = "cancelled" }
    ProviderChange { Connected = "connected", Disconnected = "disconnected" }
    /// Integrations and MCP servers by name; anyone else's own goes out as `custom`.
    IntegrationName {
        GitHub = "github", GitLab = "gitlab", Linear = "linear", Notion = "notion",
        Slack = "slack", Jira = "jira", GoogleDrive = "google_drive", Gmail = "gmail",
        GoogleCalendar = "google_calendar", Figma = "figma", Sentry = "sentry",
        Stripe = "stripe", Supabase = "supabase", Vercel = "vercel", Playwright = "playwright",
        Context7 = "context7", Kuvo = "kuvo", Custom = "custom",
    }
    IntegrationState { Connected = "connected", Failed = "failed", Dropped = "dropped" }
    /// A failure, by a fixed code.
    Code {
        Network = "network", Timeout = "timeout", NotFound = "not_found",
        Permission = "permission", DiskFull = "disk_full", Conflict = "conflict",
        Invalid = "invalid", Unavailable = "unavailable", Other = "other",
    }
    /// The action that failed.
    Operation {
        AgentStart = "agent_start", SetupPublish = "setup_publish", SessionMove = "session_move",
        WorktreeCreate = "worktree_create", RoutineStart = "routine_start",
        Notification = "notification",
    }
    Feature {
        BotCreated = "bot_created", WakeUpScheduled = "wake_up_scheduled",
        WatchScheduled = "watch_scheduled", WorkQueueAdded = "work_queue_added",
        WorktreeCreated = "worktree_created",
        MessageQueued = "message_queued", MessageSteered = "message_steered",
        MarketplaceInstalled = "marketplace_installed", AskAside = "ask_aside",
    }
    GroupChatOpener { User = "user", Bot = "bot" }
    GroupChatMemberKind { Bot = "bot", ExistingSession = "existing_session", FreshSession = "fresh_session" }
    GroupChatWaitKind { Work = "work", Unavailable = "unavailable" }
    GroupChatEnd { Decided = "decided", Open = "open", Stopped = "stopped", Incomplete = "incomplete" }
    GroupChatNoteStatus { Saved = "saved", Pending = "pending", Failed = "failed" }
    GroupChatWorkStatus { Proposed = "proposed", Started = "started", Refused = "refused" }
    RoutineKind { OneOff = "one_off", Repeating = "repeating", Watch = "watch" }
    RoutineStatus { Completed = "completed", Failed = "failed" }
    Outcome { Succeeded = "succeeded", Failed = "failed" }
    UpdateStage {
        Prepared = "prepared", Switched = "switched", HealthFailed = "health_failed",
        RolledBack = "rolled_back", Failed = "failed",
    }
    /// Why an update failed, by a fixed code.
    UpdateCode {
        Network = "network", Signature = "signature", DiskFull = "disk_full", Stage = "stage",
        HealthCheck = "health_check", StartFailed = "start_failed", Other = "other",
    }
    AppArea {
        Sessions = "sessions", Home = "home", Settings = "settings", Library = "library",
        Marketplace = "marketplace", Other = "other",
    }
    StallArea {
        Server = "server", Agents = "agents", Work = "work", Setup = "setup", Browser = "browser",
        Update = "update", Other = "other",
    }
    CrashPhase {
        Startup = "startup", Turn = "turn", Idle = "idle", Update = "update", Other = "other",
    }
    DisconnectReason {
        Network = "network", Sleep = "sleep", Quit = "quit", Update = "update",
        Kicked = "kicked", Other = "other",
    }
    NotificationKind {
        TurnDone = "turn_done", NeedsYou = "needs_you", Ask = "ask", Limit = "limit", Bot = "bot",
        Other = "other",
    }
    NotificationResult { Shown = "shown", Failed = "failed" }
    NotificationPermission {
        Allowed = "allowed", Denied = "denied", Unavailable = "unavailable", Unknown = "unknown",
    }
    /// Kuvo's own settings, by name, once you've changed them.
    Setting {
        AgentsUpdate = "agents_update_themselves", Compaction = "compaction", Browser = "browser",
        Git = "git", TimeZone = "time_zone", UsageDisplay = "usage_display",
    }
}

/// One event of the list.
#[derive(Debug)]
pub struct Spec {
    pub name: &'static str,
    pub surface: Surface,
    pub when: &'static str,
    pub properties: &'static [PropSpec],
}

#[derive(Debug)]
pub struct PropSpec {
    pub name: &'static str,
    pub kind: Kind,
}

impl Spec {
    pub fn find(name: &str) -> Option<&'static Spec> {
        EVENTS.iter().find(|spec| spec.name == name)
    }

    pub fn kind_of(&self, property: &str) -> Option<Kind> {
        self.properties.iter().find(|p| p.name == property).map(|p| p.kind)
    }
}

/// What every event carries.
pub static COMMON: &[PropSpec] = &[
    PropSpec { name: "surface", kind: Kind::Word(<Surface as crate::values::Word>::ALL) },
    PropSpec { name: "schema", kind: Kind::Number { unit: "the list's version", max: 1000.0 } },
    PropSpec { name: "version", kind: Kind::Version },
    PropSpec { name: "os", kind: Kind::Word(<Os as crate::values::Word>::ALL) },
    PropSpec { name: "cpu", kind: Kind::Word(<Cpu as crate::values::Word>::ALL) },
    PropSpec { name: "install_id", kind: Kind::Id },
    PropSpec { name: "setup_id", kind: Kind::Id },
];

macro_rules! events {
    ($($surface:ident $ty:ident $name:literal $when:literal { $($field:ident: $fty:ty),* $(,)? })*) => {
        $(
            #[derive(Clone, Debug, Default, PartialEq)]
            pub struct $ty { $(pub $field: Option<$fty>),* }
            impl From<$ty> for Event { fn from(event: $ty) -> Self { Self::$ty(event) } }
        )*
        /// An event of the list, with its properties.
        #[derive(Clone, Debug, PartialEq)]
        pub enum Event { $($ty($ty)),* }

        impl Event {
            pub fn name(&self) -> &'static str { match self { $(Self::$ty(_) => $name),* } }

            #[allow(unused_variables, unused_mut)]
            pub fn properties(&self) -> Map<String, Value> {
                let mut map = Map::new();
                match self {$(Self::$ty(event) => {$(
                    if let Some(value) = &event.$field {
                        map.insert(stringify!($field).into(), Prop::json(value));
                    }
                )*})*}
                map
            }
        }

        pub static EVENTS: &[Spec] = &[$(Spec {
            name: $name,
            surface: Surface::$surface,
            when: $when,
            properties: &[$(PropSpec { name: stringify!($field), kind: <$fty as Prop>::KIND }),*],
        }),*];
    };
}

events! {
    Box BoxInstalled "box_installed" "The first time Kuvo starts on a computer." {}
    Box BoxStarted "box_started"
        "Each time Kuvo starts: how long from process start until it serves, and how long after its own start each set-up step was done." {
        start_ms: Ms, home_ms: Ms, engine_ms: Ms, link_ms: Ms, agents_ms: Ms, server_ms: Ms,
    }
    Box SystemUncleanExit "system_unclean_exit"
        "When Kuvo starts and finds its last run ended without stopping cleanly, with how long that run had been up." {
        previous_version: Version, previous_uptime_s: Seconds,
    }
    Box SystemCrashed "system_crashed"
        "After Kuvo stopped on an internal error, sent when it next can: what it was doing and how long it had run. Never the error's text." {
        commit: Commit, phase: CrashPhase, uptime_s: Seconds,
    }
    Box SystemOperationFailed "system_operation_failed" "When one of Kuvo's own actions fails." {
        operation: Operation, code: Code,
    }
    Box SystemStalled "system_stalled"
        "When Kuvo was unresponsive for 2 seconds or more, with where it was in its own code." {
        duration_ms: Ms, frames: Frames, area: StallArea,
    }
    Box DailySummary "daily_summary" "Once a day: memory and processor use, pauses and counts." {
        memory_mb_median: Mb, memory_mb_max: Mb, cpu_percent_mean: Percent,
        cpu_percent_p95: Percent, uptime_minutes: Minutes, pauses_100ms: Count,
        pauses_500ms: Count, pauses_2s: Count, pauses_10s: Count, turns: Count,
        turns_failed: Count, tool_calls: Count, routines: Count, notifications: Count,
        setup_weeks: Weeks,
    }
    Box DailyInventory "daily_inventory"
        "Once a day on each computer: how many computers your setup has, how many bots, wake-ups and agent accounts this computer has, and which of Kuvo's settings have a saved value here." {
        computers: Count, bots: Count, wake_ups: Count, agent_accounts: Count,
        changed_settings: List<Setting>,
    }
    Box TurnFinished "turn_finished" "When an agent's turn ends, on the computer it ran on." {
        agent: Agent, provider: Provider, model: Model, started_by: StartedBy, end: TurnEnd,
        cause: Cause, retries_exhausted: bool, duration_ms: Ms, queue_wait_ms: Ms,
        agent_start_ms: Ms, first_output_ms: Ms, tokens_input: Tokens, tokens_cached: Tokens,
        tokens_cache_written: Tokens, tokens_output: Tokens, cost_usd: Usd, tool_calls: Count,
        lines_added: Count, lines_removed: Count, commits: Count, pull_requests: Count,
    }
    Box ToolUsed "tool_used" "Once per turn for each kind of tool its agent used. Never arguments." {
        agent: Agent, tool: ToolKind, calls: Count,
    }
    Box SiteVisited "site_visited" "When Kuvo's browser opens a site, as its registrable domain." {
        domain: Domain,
    }
    Box TurnReverted "turn_reverted" "When a turn's changes are taken back." {
        agent: Agent,
    }
    Box AskFinished "ask_finished" "When an agent's question or request for permission is settled." {
        agent: Agent, kind: AskKind, outcome: AskOutcome, wait_ms: Ms,
    }
    Box ApprovalDecided "approval_decided" "When a request for permission is decided, or once per turn for automatic decisions." {
        agent: Agent, decision: Decision, by: DecidedBy, count: Count,
    }
    Box AgentSignIn "agent_sign_in" "Each step of signing an agent in or out." {
        agent: Agent, step: SignInStep, method: SignInMethod, plan: Plan,
    }
    Box LimitHit "limit_hit" "When an agent stops at a usage limit." {
        agent: Agent, provider: Provider, scope: LimitScope,
    }
    Box LimitFollowed "limit_followed" "The next turn after a limit: whether you switched or waited." {
        agent: Agent, choice: LimitChoice, after_ms: Ms,
    }
    Box ConversationCompacted "conversation_compacted" "When a conversation is summarised to make room." {
        agent: Agent, trigger: Trigger, tokens_before: Tokens, tokens_after: Tokens,
    }
    Box AgentTaskStarted "agent_task_started" "When an agent hands a task to another agent." {
        agent: Agent,
    }
    Box AgentTaskFinished "agent_task_finished" "When that task ends." {
        agent: Agent, status: TaskStatus, duration_ms: Ms,
    }
    Box AgentCrashed "agent_crashed" "When an agent's program ends during a turn." {
        agent: Agent,
    }
    Box AgentRecovered "agent_recovered" "When that agent next starts and works." {
        agent: Agent, recovery_ms: Ms,
    }
    Box ProviderChanged "provider_changed" "When a model provider is connected or disconnected." {
        provider: Provider, change: ProviderChange,
    }
    Box IntegrationStatus "integration_status" "When an MCP server or integration connects, fails or drops." {
        name: IntegrationName, state: IntegrationState,
    }
    Box FeatureUsed "feature_used" "When you use one of Kuvo's features." {
        feature: Feature,
    }
    // Only the group chat host records committed changes. No identifiers or free text.
    Box GroupChatOpened "group_chat_opened" "When a group chat is created." { opener: GroupChatOpener }
    Box GroupChatStarted "group_chat_started" "When a group chat receives its purpose." {}
    Box GroupChatMemberAdded "group_chat_member_added" "When a member joins a group chat." { kind: GroupChatMemberKind }
    Box GroupChatWaited "group_chat_waited" "When a group chat waits for evidence or a missing participant." { kind: GroupChatWaitKind }
    Box GroupChatClosed "group_chat_closed" "When a group chat ends." { end: GroupChatEnd }
    Box GroupChatResultNote "group_chat_result_note" "When saving the result to the Work Queue changes status." { status: GroupChatNoteStatus }
    Box GroupChatWork "group_chat_work" "When work proposed in a group chat changes status." { status: GroupChatWorkStatus }
    Box RoutineStarted "routine_started" "When a bot's wake-up or scheduled run starts." {
        kind: RoutineKind, late_ms: Ms,
    }
    Box RoutineFinished "routine_finished" "When it ends." {
        kind: RoutineKind, status: RoutineStatus, duration_ms: Ms,
    }
    Box ComputerAdded "computer_added"
        "When adding a computer over SSH ends: how long reaching it, installing and joining took." {
        outcome: Outcome, code: Code, total_ms: Ms, reach_ms: Ms, install_ms: Ms, join_ms: Ms,
    }
    Box ComputerConnected "computer_connected"
        "The first time each run another of your computers is heard, and how long after Kuvo started." {
        connect_ms: Ms,
    }
    Box ComputerDisconnected "computer_disconnected"
        "When this computer's link to the relay drops, with how long it had been connected and a fixed reason." {
        reason: DisconnectReason, connected_s: Seconds,
    }
    Box UpdateStep "update_step" "Each step of an update on a computer." {
        step: UpdateStage, code: UpdateCode, from_version: Version, to_version: Version,
    }
    Box SetupCurrent "setup_current"
        "Sent by the main computer when all your computers run a new version, with how long since the first did." {
        spread_ms: Ms, computers: Count,
    }
    Box AnalyticsPreferenceChanged "analytics_preference_changed"
        "When the analytics switch changes; turning it off sends this last, then nothing." {
        enabled: bool,
    }
    Desktop AppStarted "app_started"
        "When the app opens, time from launch to a usable window and, when the Sessions list is shown then, to the first list drawn, with the area that opened first." {
        window_ms: Ms, first_list_ms: Ms, opened_area: AppArea,
    }
    Desktop NotificationSent "notification_sent"
        "When the app hands a notification to the system or the system refuses to show it, never its words." {
        kind: NotificationKind, result: NotificationResult, permission: NotificationPermission,
        foreground: bool,
    }
    Desktop UpdateNowShown "update_now_shown" "When the app shows Update Now." {}
    Desktop NotificationActed "notification_acted" "When you click a notification." {
        kind: NotificationKind,
    }
}

/// Every event goes out through here: the common properties and its own, each checked
/// against the list, so nothing unlisted can be sent.
pub fn check(name: &str, properties: &Map<String, Value>) -> Result<&'static Spec, String> {
    let spec = Spec::find(name).ok_or_else(|| format!("{name} isn't on the list"))?;
    for (key, value) in properties {
        let kind = spec
            .kind_of(key)
            .or_else(|| COMMON.iter().find(|p| p.name == key).map(|p| p.kind))
            .ok_or_else(|| format!("{name}.{key} isn't on the list"))?;
        if !kind.check(value) {
            return Err(format!("{name}.{key} isn't one of its values"));
        }
    }
    Ok(spec)
}

/// The list as `docs/telemetry.md` publishes it.
pub fn render() -> String {
    let mut out = String::from("### What every event carries\n\n| Property | Values |\n|---|---|\n");
    for p in COMMON {
        out += &format!("| `{}` | {} |\n", p.name, p.kind.describe());
    }
    for (surface, title) in [(Surface::Box, "Sent by each computer"), (Surface::Desktop, "Sent by the app, through its computer")] {
        out += &format!("\n## {title}\n");
        for spec in EVENTS.iter().filter(|s| s.surface == surface) {
            out += &format!("\n### `{}`\n\n{}\n", spec.name, spec.when);
            if spec.properties.is_empty() {
                continue;
            }
            out += "\n| Property | Values |\n|---|---|\n";
            for p in spec.properties {
                out += &format!("| `{}` | {} |\n", p.name, p.kind.describe());
            }
        }
    }
    out
}
