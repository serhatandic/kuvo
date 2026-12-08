//! Kuvo's own MCP server. The relay authenticates and attributes the call;
//! the tool names and page scripts are built from the shared definitions.
use http::Method;
use http_body_util::BodyExt;
use kuvo_agents::tool_relay::NativeTools;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LocalOrigin, Transport, WeakDispatcher};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, io, path::PathBuf, pin::Pin, sync::{Arc, OnceLock}, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definitions {
    tools: Vec<Value>,
    /// The routing guide's lines for every session, then a plain session's or a bot's, then the
    /// rules that cross tools.
    instructions: String,
    routes_plain: String,
    routes_bot: String,
    rules: String,
    vault_instructions: String,
}

/// Only the resident's live page code can attach this to a dispatcher call.
#[derive(Clone, Copy)]
pub(crate) struct VaultBrowserFill {
    pub session_bound: bool,
}

pub use kuvo_store::own_tools::BOT_ONLY;

/// Whether a conversation is a bot's (or works for one, as its subagent does).
pub trait BotSessions: Send + Sync {
    fn is_bot<'a>(&'a self, session: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

pub struct ToolServer {
    definitions: Definitions,
    dispatcher: OnceLock<WeakDispatcher>,
    browser: OnceLock<super::manager::Browser>,
    skill_editor: OnceLock<Arc<crate::marketplace::routes::skill_editor::Editor>>,
    marketplace: OnceLock<std::sync::Weak<crate::marketplace::routes::MarketplaceService>>,
    bots: OnceLock<Arc<dyn BotSessions>>,
    home: PathBuf,
    mac: bool,
    version: String,
    client: reqwest::Client,
}
impl Definitions {
    fn current() -> io::Result<Self> {
        let mut definitions: Self =
            serde_json::from_str(include_str!("../../../../resources/browser/config.json"))
                .map_err(io::Error::other)?;
        definitions.tools.push(super::help::definition());
        Ok(definitions)
    }
}

impl ToolServer {
    pub fn new(home: PathBuf, mac: bool) -> io::Result<Self> {
        let definitions = Definitions::current()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(io::Error::other)?;
        let version = kuvo_store::files::text_of(&kuvo_store::home::carried(&home, "box-version"))
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "dev".into());
        Ok(Self {
            definitions,
            dispatcher: OnceLock::new(),
            browser: OnceLock::new(),
            skill_editor: OnceLock::new(),
            marketplace: OnceLock::new(),
            bots: OnceLock::new(),
            home,
            mac,
            version,
            client,
        })
    }
    pub fn set_skill_editor(&self, editor: Arc<crate::marketplace::routes::skill_editor::Editor>) {
        let _ = self.skill_editor.set(editor);
    }
    pub fn set_browser(&self, browser: super::manager::Browser) {
        let _ = self.browser.set(browser);
    }
    pub fn set_marketplace(&self, marketplace: &std::sync::Arc<crate::marketplace::routes::MarketplaceService>) {
        let _ = self.marketplace.set(std::sync::Arc::downgrade(marketplace));
    }
    /// How to tell a bot's conversation, to offer bot-only tools to bots alone. Until it's set,
    /// every conversation is offered every tool.
    pub fn set_bots(&self, bots: Arc<dyn BotSessions>) {
        let _ = self.bots.set(bots);
    }
    pub(super) fn help_desktop_version(&self) -> Option<String> {
        crate::mac_app::read(&self.home.join("run"))?.desktop_version
    }
    pub(super) async fn help_apps(&self) -> Option<Vec<Value>> {
        self.marketplace.get()?.upgrade()?.help_apps().await
    }
    /// The added integrations' list isn't confirmed with the main computer: one missing from it
    /// may still be added (unknown where Marketplace isn't there).
    pub(super) fn help_apps_may_be_missing(&self) -> Option<bool> {
        Some(!self.marketplace.get()?.upgrade()?.list_state().confirmed())
    }
    pub fn attach(&self, dispatcher: &Dispatcher) {
        let _ = self.dispatcher.set(dispatcher.downgrade());
    }
    pub(super) async fn route(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        cancel: CancellationToken,
    ) -> Option<(u16, Value)> {
        self.route_scoped(method, path, body, cancel, http::Extensions::new())
            .await
    }
    pub(super) async fn vault_fill(
        &self,
        body: Value,
        session_bound: bool,
        cancel: CancellationToken,
    ) -> Option<(u16, Value)> {
        let mut extensions = http::Extensions::new();
        extensions.insert(VaultBrowserFill { session_bound });
        self.route_scoped(
            Method::POST,
            "kuvo/vault/fill",
            Some(body),
            cancel,
            extensions,
        )
        .await
    }

    async fn route_scoped(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        cancel: CancellationToken,
        extensions: http::Extensions,
    ) -> Option<(u16, Value)> {
        let dispatcher = self.dispatcher.get()?.upgrade()?;
        let request = DispatchRequest {
            method,
            path: path.to_owned(),
            headers: Default::default(),
            body: body.map(|v| v.to_string().into()).unwrap_or_default(),
            caller: Caller::Local(Transport::Http {
                origin: LocalOrigin::Direct,
                internal: true,
            }),
        };
        let answer = dispatcher
            .dispatch_scoped(request, cancel, extensions)
            .await;
        let status = answer.status.as_u16();
        let body = answer.body.collect().await.ok()?.to_bytes();
        Some((status, serde_json::from_slice(&body).ok()?))
    }
    async fn list(&self, path: &str, cancel: CancellationToken) -> (Vec<Value>, String) {
        let Some((200, value)) = self.route(Method::GET, path, None, cancel).await else {
            return (vec![], String::new());
        };
        (
            value["tools"].as_array().cloned().unwrap_or_default(),
            value["instructions"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }
    /// Whether the bot-only tools are `session`'s: a bot's conversation's (or one working for
    /// it). One that can't be identified isn't. Until the box's bots are known, every one is.
    async fn bot(&self, session: Option<&str>) -> bool {
        match (session, self.bots.get()) {
            (_, None) => true,
            (Some(session), Some(bots)) => bots.is_bot(session).await,
            (None, Some(_)) => false,
        }
    }

    fn routes_for(&self, bot: bool) -> &str {
        if bot { &self.definitions.routes_bot } else { &self.definitions.routes_plain }
    }

    async fn tool_list(&self, session: Option<&str>, cancel: CancellationToken) -> (Vec<Value>, String) {
        let ((vault, _), (queue, _)) = tokio::join!(
            self.list("kuvo/vault/tools", cancel.clone()),
            self.list("kuvo/work-queue/tools", cancel)
        );
        // Decided once, as the conversation starts: a bot stays a bot. A connection shared by
        // several conversations (OpenCode's) lists every tool, without what the bot's or the
        // plain ones are for: its agent narrows each conversation's by `offers_bot_tools` and
        // tells it `routes`, and each call is checked by who makes it.
        let bot = match session {
            Some(_) => Some(self.bot(session).await),
            None => None,
        };
        let mut tools = self.definitions.tools.clone();
        // Offer show_widget again when the desktop app can draw widgets in chat.
        tools.retain(|t| t["name"] != "show_widget");
        if bot == Some(false) {
            tools.retain(|t| !t["name"].as_str().is_some_and(|name| BOT_ONLY.contains(&name)));
        }
        let routes = bot.map_or("", |bot| self.routes_for(bot));
        let mut note = format!("{}{routes}{}", self.definitions.instructions, self.definitions.rules);
        if vault.is_empty() {
            if let Some(sign_in) = tools.iter_mut().find(|t| t["name"] == "browser_sign_in")
                && let Some(fields) = sign_in["inputSchema"]["properties"].as_object_mut()
            {
                fields.remove("item");
            }
        } else {
            note.push('\n');
            note.push_str(&self.definitions.vault_instructions);
        }
        tools.extend(vault);
        tools.extend(queue);
        if self.skill_editor.get().is_some() { tools.push(crate::marketplace::routes::skill_editor::Editor::tool_definition()); }
        (tools, note)
    }
    // Check the same schemas that tools/list publishes, before a handler can
    // ignore a misspelled field or make any changes. Use the full static schema
    // for browser tools, including fields hidden when the vault is disabled.
    async fn check_fields(
        &self,
        name: &str,
        arguments: &Value,
        cancel: CancellationToken,
    ) -> Result<Option<String>, String> {
        let Some(args) = arguments.as_object().filter(|args| !args.is_empty()) else {
            return Ok(None);
        };
        let dynamic;
        let tools = if name.starts_with("queue_") {
            dynamic = self.list("kuvo/work-queue/tools", cancel).await.0;
            &dynamic
        } else if name.starts_with("vault_") {
            dynamic = self.list("kuvo/vault/tools", cancel).await.0;
            &dynamic
        } else {
            &self.definitions.tools
        };
        let Some(properties) = tools.iter().find(|tool| tool["name"] == name)
            .and_then(|tool| tool["inputSchema"]["properties"].as_object())
        else {
            return Ok(None); // The handler reports an unavailable or unknown tool.
        };
        // Published by older releases, no longer acted on. Keep stale agent
        // tool lists working, but make it clear the old field had no effect.
        let retired = match name {
            "start_session" => &["mode", "step", "wait"][..],
            "send_message" => &["wait"][..],
            "queue_labels" => &["save"][..],
            _ => &[],
        };
        let unknown = args.keys().filter(|key| !properties.contains_key(*key));
        let (mut former, mut invalid): (Vec<_>, Vec<_>) = unknown.partition(|key| retired.contains(&key.as_str()));
        former.sort();
        invalid.sort();
        let words = |keys: &[&String]| keys.iter().map(|key| format!("'{key}'")).collect::<Vec<_>>().join(", ");
        if !invalid.is_empty() {
            let mut why = format!("{name} has no {}", words(&invalid));
            if name.starts_with("queue_") && invalid.iter().any(|key| key.as_str() == "lane") && properties.contains_key("labels") {
                if let Some(label) = args["lane"].as_str() {
                    why.push_str(&format!("; use labels: {}", json!([label])));
                } else {
                    why.push_str("; use labels instead");
                }
            }
            if name.starts_with("queue_") && invalid.iter().any(|key| key.as_str() == "category") && properties.contains_key("labels") {
                why.push_str("; use status for where it stands and labels for what kind of work it is");
            }
            let valid = properties.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
            why.push_str(&format!(". Valid parameters: {}.", if valid.is_empty() { "none" } else { &valid }));
            return Err(why);
        }
        let mut import_category = false;
        for (key, value) in args {
            if let Some(schema) = properties.get(key) {
                if let Some(why) = nested_unknown(value, schema, key, name == "queue_import", &mut import_category) {
                    return Err(format!("{name} {why}"));
                }
            }
        }
        let mut warnings = Vec::new();
        if !former.is_empty() {
            warnings.push(format!("Warning: {name} no longer uses {}. These parameters were ignored.", words(&former)));
        }
        if import_category {
            warnings.push("Warning: queue_import accepts the older 'category' field; use status or label instead.".into());
        }
        Ok((!warnings.is_empty()).then(|| warnings.join("\n")))
    }

    async fn call(
        &self,
        session: Option<&str>,
        session_bound: bool,
        params: &Value,
        cancel: CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        if name == "skill_draft" {
            return match self.skill_editor.get() {
                Some(editor) => match editor.tool(session, session_bound, &params["arguments"]).await {
                    Ok(()) => text("Updated the unsaved skill draft.", false),
                    Err(why) => text(why, true),
                },
                None => text("There’s no active skill draft here.", true),
            };
        }
        if self.skill_editor.get().is_some_and(|editor| editor.has_run(session)) {
            return text("This turn only writes the unsaved skill through skill_draft.", true);
        }
        if BOT_ONLY.contains(&name) && !self.bot(session).await {
            return text(format!("{name} is a bot's tool, and this conversation isn't a bot's."), true);
        }
        let warning = match self.check_fields(name, &params["arguments"], cancel.clone()).await {
            Ok(warning) => warning,
            Err(why) => return text(why, true),
        };
        let mut answer = self.dispatch_call(session, session_bound, params, cancel, progress).await;
        if let Some(warning) = warning
            && let Some(content) = answer["content"].as_array_mut()
        {
            content.push(json!({"type":"text","text":warning}));
        }
        answer
    }

    async fn dispatch_call(
        &self,
        session: Option<&str>,
        session_bound: bool,
        params: &Value,
        cancel: CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        if name == "kuvo_help" {
            return super::help::answer(self, &params["arguments"], cancel).await;
        }
        // (The list is the conversation's own steps: the box reads it from the call, as it reads
        // every agent's to-do tool's, and keeps nothing else.)
        if name == kuvo_store::todos::OWN_TOOL {
            let todos = params["arguments"]["todos"].as_array();
            let each_known = todos.is_some_and(|todos| todos.iter().all(|todo| {
                todo["title"].as_str().is_some_and(|title| !title.trim().is_empty())
                    && matches!(todo["status"].as_str(), Some("pending" | "in_progress" | "completed" | "blocked"))
            }));
            return match each_known {
                true => text("Updated the to-do list the user sees.", false),
                false => text("Give `todos`: every item, each with a `title` and a `status` of pending, in_progress, completed or blocked.", true),
            };
        }
        let (route, fallback) = if name.starts_with("vault_") {
            (
                "kuvo/vault/tools",
                "This machine's vault can't be reached now. Try again in a moment.",
            )
        } else if name.starts_with("queue_") {
            (
                "kuvo/work-queue/tools",
                "Kuvo on this machine can't be reached now. Try again in a moment.",
            )
        } else if name.starts_with("browser_") {
            return self
                .browser(session, session_bound, params, cancel, progress)
                .await;
        } else {
            (
                "kuvo/agent-tools",
                "Kuvo Code on this machine didn't answer. Try again in a moment.",
            )
        };
        let operation = params["_meta"]["kuvo.operation"].as_str();
        let body = json!({"name":name,"arguments":params["arguments"].as_object().cloned().unwrap_or_default(),"session":session,"operation":operation});
        let mut extensions = http::Extensions::new();
        if name.starts_with("vault_") && let Some(session) = session {
            extensions.insert(crate::vault::VaultToolOrigin { session: session.into(), session_bound });
        }
        if name.starts_with("queue_")
            && let Some(session) = session
        {
            extensions.insert(kuvo_engine::QueueToolOrigin {
                session: session.into(),
                session_bound,
            });
        }
        match self
            .route_scoped(Method::POST, route, Some(body), cancel, extensions)
            .await
        {
            Some((200, answer)) if answer["text"].is_string() => {
                let mut words = answer["text"].as_str().unwrap_or_default().to_owned();
                if name == "send_message"
                    && let Some(delivery) = answer["delivery"].as_str()
                {
                    words.push_str(&format!("\nDelivery: {delivery}."));
                }
                text(words, answer["isError"] == true)
            }
            Some((_, answer)) => text(answer["message"].as_str().unwrap_or(fallback), true),
            None => text(fallback, true),
        }
    }
    async fn browser(
        &self,
        session: Option<&str>,
        session_bound: bool,
        params: &Value,
        cancel: CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Value {
        let run = self.home.join("run");
        let registered = self.mac
            && crate::mac_app::read(&run)
                .is_some_and(|app| app.tools.is_some() || app.bundle.is_some());
        if !registered {
            return self
                .own_browser(session, session_bound, params, cancel, progress)
                .await;
        }
        let mut gone: Option<String> = None;
        for _ in 0..2 {
            let mut tools = if gone.is_none() {
                crate::mac_app::read(&run).and_then(|r| r.tools)
            } else {
                None
            };
            if tools.is_none() {
                let body = gone
                    .as_ref()
                    .map_or_else(|| json!({}), |token| json!({"gone":token}));
                let opened = tokio::select! {
                    ()=cancel.cancelled()=>return text("The call was stopped.",true),
                    result=self.route(Method::POST,"kuvo/box/app/open",Some(body),cancel.clone())=>result,
                };
                match opened {
                    Some((200, _)) => tools = crate::mac_app::read(&run).and_then(|r| r.tools),
                    _ => {
                        return self
                            .own_browser(session, session_bound, params, cancel, progress)
                            .await;
                    }
                }
            }
            let Some(tools) = tools else {
                return self
                    .own_browser(session, session_bound, params, cancel, progress)
                    .await;
            };
            let id = fresh();
            let client_id = fresh();
            let send = |message: Value| {
                let mut request = self
                    .client
                    .post(&tools.url)
                    .bearer_auth(&tools.token)
                    .header("accept", "application/json, text/event-stream")
                    .header("mcp-session-id", &client_id);
                if let Some(session) = session {
                    request = request.header("x-kuvo-session", session);
                }
                request.json(&message)
            };
            let request =
                send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params})).send();
            let mut pending=AppCall(Some(send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})).timeout(Duration::from_secs(5))));
            let result = tokio::select! {
                answer=request=>answer,
                ()=cancel.cancelled()=>return text("The call was stopped.",true),
            };
            let answer = match result {
                Ok(answer) => answer,
                Err(error) if error.is_connect() => {
                    pending.0.take();
                    gone = Some(tools.token);
                    continue;
                }
                Err(error) => return text(format!("The call didn't finish: {error}"), true),
            };
            let status = answer.status();
            let parsed = tokio::select! {
                result=answer.json::<Value>()=>result.ok(),
                ()=cancel.cancelled()=>return text("The call was stopped.",true),
            };
            pending.0.take();
            if let Some(answer) = parsed
                && answer["jsonrpc"] == "2.0"
                && answer["id"] == id
            {
                return answer.get("result").cloned().unwrap_or_else(|| {
                    text(
                        answer["error"]["message"].as_str().map_or_else(
                            || format!("Kuvo Code's browser said {}.", status.as_u16()),
                            |message| format!("Kuvo Code's browser said: {message}"),
                        ),
                        true,
                    )
                });
            }
            // A response arrived, so the app might already have acted. Never
            // repeat this step on either browser when its outcome is unknown.
            return text(
                "Kuvo Code on this Mac didn't take the browser's call. Ask the user to open Kuvo Code, then try again.",
                true,
            );
        }
        // Both connection attempts failed before a tool could be delivered.
        self.own_browser(session, session_bound, params, cancel, progress)
            .await
    }
    async fn own_browser(
        &self,
        session: Option<&str>,
        session_bound: bool,
        params: &Value,
        cancel: CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Value {
        if cancel.is_cancelled() {
            return text("The call was stopped.", true);
        }
        match self.browser.get() {
            Some(browser) => {
                browser
                    .call(self, session, session_bound, params, cancel, progress)
                    .await
            }
            None => text("The browser couldn't start.", true),
        }
    }
}
struct AppCall(Option<reqwest::RequestBuilder>);
impl Drop for AppCall {
    fn drop(&mut self) {
        if let Some(request) = self.0.take() {
            tokio::spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}
fn fresh() -> String {
    let mut bytes = [0; 16];
    let _ = getrandom::fill(&mut bytes);
    hex::encode(bytes)
}
// Only descend into structures with declared fields or items. Some schemas
// deliberately leave a value open-ended; do not guess its contents.
fn nested_unknown(value: &Value, schema: &Value, path: &str, import: bool, import_category: &mut bool) -> Option<String> {
    if let (Some(fields), Some(properties)) = (value.as_object(), schema["properties"].as_object()) {
        for (key, field) in fields {
            let next = format!("{path}.{key}");
            let Some(property) = properties.get(key) else {
                if import && path.starts_with("items[") && path.ends_with(']') && key == "category" {
                    *import_category = true;
                    continue;
                }
                let valid = properties.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
                return Some(format!("has no '{next}'. Valid parameters in {path}: {}.", if valid.is_empty() { "none" } else { &valid }));
            };
            if let Some(why) = nested_unknown(field, property, &next, import, import_category) {
                return Some(why);
            }
        }
    }
    if let (Some(items), Some(schema)) = (value.as_array(), schema.get("items")) {
        for (index, item) in items.iter().enumerate() {
            if let Some(why) = nested_unknown(item, schema, &format!("{path}[{index}]"), import, import_category) {
                return Some(why);
            }
        }
    }
    None
}

pub(super) fn text(words: impl Into<String>, error: bool) -> Value {
    json!({"content":[{"type":"text","text":words.into()}],"isError":error})
}
impl NativeTools for ToolServer {
    fn exclusive(&self, session: Option<&str>) -> bool {
        self.skill_editor.get().is_some_and(|editor| editor.has_run(session))
    }

    fn offers_bot_tools<'a>(&'a self, session: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(self.bot(Some(session)))
    }

    fn routes(&self, bot: bool) -> String {
        self.routes_for(bot).to_owned()
    }

    fn request<'a>(
        &'a self,
        session: Option<&'a str>,
        session_bound: bool,
        message: Value,
        cancel: CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let id = message["id"].clone();
            let params = &message["params"];
            let result = match message["method"].as_str().unwrap_or_default() {
                "initialize" => {
                    let note = if self.exclusive(session) { "Write the unsaved skill with skill_draft.".into() } else { self.tool_list(session, cancel).await.1 };
                    let wanted = params["protocolVersion"].as_str().unwrap_or_default();
                    let version = if ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]
                        .contains(&wanted)
                    {
                        wanted
                    } else {
                        "2025-06-18"
                    };
                    json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":kuvo_store::own_tools::SERVER,"title":"Kuvo","version":self.version},"instructions":note})
                }
                "ping" => json!({}),
                "tools/list" if self.exclusive(session) => json!({"tools":[crate::marketplace::routes::skill_editor::Editor::tool_definition()]}),
                "tools/list" => json!({"tools":self.tool_list(session, cancel).await.0}),
                "tools/call" => {
                    self.call(session, session_bound, params, cancel, progress)
                        .await
                }
                method => {
                    return json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("Unknown method {method}")}});
                }
            };
            json!({"jsonrpc":"2.0","id":id,"result":result})
        })
    }
}

#[cfg(test)]
mod wording_tests {
    use super::*;

    #[test]
    fn agent_tools_only_describe_current_permission_modes() {
        let definitions = Definitions::current().unwrap();
        let start = definitions
            .tools
            .iter()
            .find(|tool| tool["name"] == "start_session")
            .unwrap();
        let approval = &start["inputSchema"]["properties"]["approval"];
        assert!(
            approval["description"]
                .as_str()
                .unwrap()
                .contains("Auto isn't available")
        );
        assert!(
            !definitions
                .tools
                .iter()
                .any(|tool| tool.to_string().to_lowercase().contains("sandbox"))
        );
        assert!(!definitions.instructions.to_lowercase().contains("sandbox"));
        assert!(
            !definitions
                .vault_instructions
                .to_lowercase()
                .contains("sandbox")
        );
    }
}
