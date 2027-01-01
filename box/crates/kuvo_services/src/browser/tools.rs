//! Kuvo's own MCP server. The relay authenticates and attributes the call;
//! the tool names and page scripts are built from the shared definitions.
use http::Method;
use http_body_util::BodyExt;
use kuvo_agents::{person_waits::PersonWaits, tool_relay::NativeTools};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LocalOrigin, Transport, WeakDispatcher};
use kuvo_store::own_tools;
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
    fn is_root_bot<'a>(&'a self, root: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        self.is_bot(root)
    }
}

/// How the box weighs one of its tools run through call_tool: as a direct call to it is, in the
/// conversation (`session`) whose running step it is, by that conversation's own permissions.
pub trait ToolApproval: Send + Sync {
    /// Whether it may run; why not, in words for the agent.
    fn approve<'a>(
        &'a self,
        session: &'a str,
        session_bound: bool,
        name: &'a str,
        arguments: &'a Value,
        operation: Option<&'a str>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

pub struct ToolServer {
    definitions: Definitions,
    group_chats: Vec<Value>,
    group_chats_enabled: OnceLock<bool>,
    dispatcher: OnceLock<WeakDispatcher>,
    browser: OnceLock<super::manager::Browser>,
    marketplace: OnceLock<std::sync::Weak<crate::marketplace::routes::MarketplaceService>>,
    bots: OnceLock<Arc<dyn BotSessions>>,
    approval: OnceLock<Arc<dyn ToolApproval>>,
    person_waits: OnceLock<PersonWaits>,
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
        definitions.tools.push(json!({
            "name":"my_asks",
            "description":"List your open questions and cards, or withdraw one with its id and a short reason (why).",
            "inputSchema":{"type":"object","properties":{"id":{"type":"string"},"why":{"type":"string","maxLength":200}},"additionalProperties":false}
        }));
        // The picker and tool schema share the same vocabulary.
        let kit: Value = serde_json::from_str(include_str!("../../../../resources/shared/bot-words.json"))
            .map_err(io::Error::other)?;
        let mut look = json!({"type":"object", "properties":{}});
        for part in ["color", "shape", "face", "material"] {
            look["properties"][part] = json!({"type":"string", "enum":kit["looks"][format!("{part}s")]});
        }
        for tool in &mut definitions.tools {
            let team = tool["name"] == "bot_propose";
            if team || tool["name"] == "bot_change" {
                let fields = &mut tool["inputSchema"]["properties"];
                fields["look"] = look.clone();
                if team {
                    fields["bots"]["items"]["properties"]["look"] = look.clone();
                }
            }
        }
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
            group_chats: serde_json::from_str(own_tools::GROUP_CHAT_CATALOG).map_err(io::Error::other)?,
            group_chats_enabled: OnceLock::new(),
            dispatcher: OnceLock::new(),
            browser: OnceLock::new(),
            marketplace: OnceLock::new(),
            bots: OnceLock::new(),
            approval: OnceLock::new(),
            person_waits: OnceLock::new(),
            home,
            mac,
            version,
            client,
        })
    }
    pub fn set_browser(&self, browser: super::manager::Browser) {
        let _ = self.browser.set(browser);
    }
    pub fn set_marketplace(&self, marketplace: &std::sync::Arc<crate::marketplace::routes::MarketplaceService>) {
        let _ = self.marketplace.set(std::sync::Arc::downgrade(marketplace));
    }
    /// The resident conversation policy used for indirect calls.
    pub fn set_approval(&self, approval: Arc<dyn ToolApproval>) {
        let _ = self.approval.set(approval);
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
    /// What the person wrote while a call waited for them comes with its answer, where their
    /// agent takes no message mid-turn.
    pub fn attach_person_waits(&self, waits: PersonWaits) {
        let _ = self.person_waits.set(waits);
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

    pub(super) async fn root_bot(&self, root: &str) -> bool {
        match self.bots.get() {
            Some(bots) => bots.is_root_bot(root).await,
            None => false,
        }
    }

    // Feature names are fixed for this resident's lifetime. A failed read
    // before the dispatcher is available must not permanently hide tools.
    async fn offers_group_chats(&self, cancel: CancellationToken) -> bool {
        if let Some(enabled) = self.group_chats_enabled.get() {
            return *enabled;
        }
        let Some((200, info)) = self.route(Method::GET, "kuvo/info", None, cancel).await else {
            return false;
        };
        let Some(features) = info["features"].as_array() else { return false };
        *self.group_chats_enabled.get_or_init(|| features.iter().any(|feature| feature == kuvo_protocol::group_chats::FEATURE))
    }

    fn routes_for(&self, bot: bool) -> String {
        if !bot { return self.definitions.routes_plain.clone() }
        let mut routes = self.definitions.routes_bot.clone();
        if self.group_chats_enabled.get() == Some(&true) {
            routes.push_str("\n- A discussion among several: group_chat_open.");
        }
        routes
    }

    /// What a conversation is told as it starts: which tool is for what, in the fewest words that
    /// say it, since the tools' own descriptions say the rest. An agent may keep only so much of
    /// it (Claude Code 2,048 characters), and what's cut is the end: the rules and the Vault.
    fn guide(&self, bot: Option<bool>, vault: bool) -> String {
        let Definitions { instructions, rules, vault_instructions, .. } = &self.definitions;
        let routes = bot.map(|bot| self.routes_for(bot)).unwrap_or_default();
        let vault = if vault { format!("\n{vault_instructions}") } else { String::new() };
        let mac = if self.offers_mac_permissions() { "\n- macOS denial or blank screenshot? mac_ask." } else { "" };
        format!("{instructions}{mac}{routes}\n- Unlisted? find_tools describes it, call_tool runs it.{rules}{vault}")
    }

    // A machine's Helper can become available after the tool server starts.
    fn offers_mac_permissions(&self) -> bool {
        self.mac || crate::mac_permissions::machine_helper(&self.home)
    }

    async fn tool_list(&self, session: Option<&str>, cancel: CancellationToken) -> (Vec<Value>, String) {
        let (group_chats, (vault, _), (queue, _)) = tokio::join!(
            self.offers_group_chats(cancel.clone()),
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
        if group_chats { tools.extend_from_slice(&self.group_chats); }
        if bot == Some(false) {
            tools.retain(|t| !t["name"].as_str().is_some_and(|name| {
                BOT_ONLY.contains(&name) || own_tools::GROUP_CHAT_BOT_ONLY.contains(&name)
            }));
        }
        let note = self.guide(bot, !vault.is_empty());
        if vault.is_empty() {
            if let Some(sign_in) = tools.iter_mut().find(|t| t["name"] == "browser_sign_in")
                && let Some(fields) = sign_in["inputSchema"]["properties"].as_object_mut()
            {
                fields.remove("item");
            }
        }
        // Older agents can still invoke the original Vault-only name.
        tools.extend(vault.into_iter().filter(|tool| tool["name"] != "vault_withdraw"));
        tools.extend(queue);
        (tools, note)
    }

    /// What tools/list hands an agent: the few tools every conversation needs (a bot's too, for
    /// a bot or a connection shared by several conversations), and the pair that finds and runs
    /// the rest. Every definition listed is sent with each of the agent's steps.
    async fn listed(&self, session: Option<&str>, cancel: CancellationToken) -> Vec<Value> {
        let bot = match session {
            Some(_) => Some(self.bot(session).await),
            None => None,
        };
        let (mut tools, _) = self.tool_list(session, cancel).await;
        tools.retain(|tool| {
            let name = tool["name"].as_str().unwrap_or_default();
            match bot {
                Some(bot) => own_tools::LISTED.contains(&name) || (bot && own_tools::LISTED_BOT.contains(&name)),
                None => own_tools::listed_shared(name),
            }
        });
        tools.extend(finder());
        tools
    }

    /// find_tools' answer: with no words, the name and first sentence of each tool this
    /// conversation may use; with words or names, the full definitions of those that match.
    async fn find(&self, session: Option<&str>, arguments: &Value, cancel: CancellationToken) -> Value {
        let (tools, _) = self.tool_list(session, cancel).await;
        let query = arguments["query"].as_str().unwrap_or_default().to_lowercase();
        let words: Vec<&str> = query
            .split(|c: char| c.is_whitespace() || c == ',')
            .map(own_tools::bare)
            .filter(|word| !word.is_empty())
            .collect();
        let named = |tool: &Value| tool["name"].as_str().unwrap_or_default().to_owned();
        if let Some(instead) = words.iter().find_map(|word| own_tools::gone(word)) {
            return text(instead, true);
        }
        if words.is_empty() {
            let lines: Vec<String> = tools.iter().map(|tool| {
                let description = tool["description"].as_str().unwrap_or_default();
                let first = description.split_inclusive(". ").next().unwrap_or(description).trim();
                format!("{}: {first}", named(tool))
            }).collect();
            return text(format!("{}\n\nAsk find_tools with a name or a few words for a tool's arguments; run it with call_tool.", lines.join("\n")), false);
        }
        // An exact name first, then a name with the word in it, then a description.
        let rank = |tool: &Value| -> Option<u8> {
            let name = named(tool);
            let description = tool["description"].as_str().unwrap_or_default().to_lowercase();
            words.iter().filter_map(|word| {
                if name == *word { Some(0) }
                else if name.contains(word) { Some(1) }
                else if description.contains(word) { Some(2) }
                else { None }
            }).min()
        };
        let mut found: Vec<(u8, &Value)> = tools.iter().filter_map(|tool| Some((rank(tool)?, tool))).collect();
        found.sort_by_key(|(rank, _)| *rank);
        if found.is_empty() {
            let names: Vec<String> = tools.iter().map(named).collect();
            return text(format!("None of Kuvo's tools matches \"{query}\". They are: {}.", names.join(", ")), false);
        }
        const SHOWN: usize = 6;
        let shown: Vec<Value> = found.iter().take(SHOWN).map(|(_, tool)| json!({"name":tool["name"],"description":tool["description"],"inputSchema":tool["inputSchema"]})).collect();
        let mut words = serde_json::to_string(&shown).unwrap_or_default();
        if found.len() > SHOWN {
            let more: Vec<String> = found[SHOWN..].iter().map(|(_, tool)| named(tool)).collect();
            words.push_str(&format!("\nAlso matching (ask for one by name): {}.", more.join(", ")));
        }
        words.push_str("\nRun one with call_tool: its name, and its arguments as an object.");
        text(words, false)
    }

    /// call_tool's call as the call of the tool it names, which only this conversation's own
    /// tools can be: the same checks and the same answer as if it were called directly.
    async fn through(&self, session: Option<&str>, params: &Value, cancel: CancellationToken) -> Result<Value, String> {
        let arguments = &params["arguments"];
        let Some(named) = arguments["name"].as_str().filter(|name| !name.trim().is_empty()) else {
            return Err("call_tool needs the name of the tool to run (find_tools lists them).".into());
        };
        let name = own_tools::bare(named.trim());
        if name.starts_with("integration_") {
            return Err(format!("{name} is an integration's: run it with integration_call."));
        }
        // (Its arguments go under `arguments`: given beside its name, they'd be lost.)
        let stray: Vec<&str> = arguments.as_object().into_iter().flatten()
            .map(|(key, _)| key.as_str()).filter(|key| !["name", "arguments"].contains(key)).collect();
        if !stray.is_empty() {
            return Err(format!("call_tool takes only name and arguments: put {} under arguments.", stray.join(", ")));
        }
        if let Some(instead) = own_tools::gone(name) {
            return Err(instead.to_owned());
        }
        let (tools, _) = self.tool_list(session, cancel).await;
        // (A bot's tool, asked for by another conversation, is refused as when called directly; a
        // Vault or Work Queue tool whose route doesn't answer just now says so, as when called directly.)
        let known = tools.iter().any(|tool| tool["name"] == name)
            || BOT_ONLY.contains(&name)
            || name.starts_with("vault_")
            || name.starts_with("queue_");
        if [own_tools::FIND, own_tools::CALL].contains(&name) || !known {
            return Err(format!("Kuvo has no tool named {name} for this conversation. find_tools lists them."));
        }
        let given = &arguments["arguments"];
        if !given.is_null() && !given.is_object() {
            return Err(format!("call_tool's arguments for {name} must be an object."));
        }
        let mut inner = json!({"name":name,"arguments":if given.is_object() { given.clone() } else { json!({}) }});
        if let Some(meta) = params.get("_meta") {
            inner["_meta"] = meta.clone();
        }
        Ok(inner)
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
        } else if own_tools::GROUP_CHAT_TOOLS.contains(&name) {
            &self.group_chats
        } else {
            &self.definitions.tools
        };
        let Some(properties) = tools.iter().find(|tool| tool["name"] == name)
            .and_then(|tool| tool["inputSchema"]["properties"].as_object())
        else {
            return Ok(None); // The handler reports an unavailable or unknown tool.
        };
        // COMPAT(2027-03-11): Published by older releases, no longer acted on. Keep stale agent
        // tool lists working, but make it clear the old field had no effect.
        // Goes when all supported peers, clients and rollback releases use the replacement.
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
        let through;
        let via = params["name"] == own_tools::CALL;
        let params = if via {
            through = match self.through(session, params, cancel.clone()).await {
                Ok(inner) => inner,
                Err(why) => return text(why, true),
            };
            &through
        } else {
            params
        };
        let name = params["name"].as_str().unwrap_or_default();
        if let Some(instead) = own_tools::gone(name) {
            return text(instead, true);
        }
        if name == own_tools::FIND {
            return self.find(session, &params["arguments"], cancel).await;
        }
        if own_tools::GROUP_CHAT_TOOLS.contains(&name) && !self.offers_group_chats(cancel.clone()).await {
            return text(format!("Kuvo has no tool named {name} for this conversation."), true);
        }
        if (BOT_ONLY.contains(&name) || own_tools::GROUP_CHAT_BOT_ONLY.contains(&name)) && !self.bot(session).await {
            return text(format!("{name} is a bot's tool, and this conversation isn't a bot's."), true);
        }
        let warning = match self.check_fields(name, &params["arguments"], cancel.clone()).await {
            Ok(warning) => warning,
            Err(why) => return text(why, true),
        };
        // Run through call_tool, it's weighed on the box as a direct call to it is, whatever its
        // agent asked about call_tool itself. (The Work Queue's own route already does so.)
        if via && !name.starts_with("queue_") {
            let refused = match (session, self.approval.get()) {
                (Some(session), Some(approval)) => {
                    let operation = params["_meta"]["kuvo.operation"].as_str();
                    approval.approve(session, session_bound, name, &params["arguments"], operation, cancel.clone()).await.err()
                }
                (None, _) => Some(format!("Kuvo couldn't tell which conversation runs {name}.")),
                (_, None) => Some(format!("{name} can't be run through call_tool here.")),
            };
            if let Some(why) = refused {
                return text(why, true);
            }
        }
        let mut answer = self.dispatch_call(session, session_bound, params, cancel, progress).await;
        if let Some(warning) = warning
            && let Some(content) = answer["content"].as_array_mut()
        {
            content.push(json!({"type":"text","text":warning}));
        }
        if let Some(waits) = self.person_waits.get()
            && let Some(session) = session
            && let Some(content) = answer["content"].as_array_mut()
            && let Some(words) = waits.take_words(session)
        {
            content.push(json!({"type":"text","text":format!("The user's message:\n\n{words}")}));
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
        if name == "mac_ask" && !self.offers_mac_permissions() {
            return text("macOS permissions don’t apply to Kuvo on this computer.", false);
        }
        let given = |key: &str| params["arguments"][key].as_str().filter(|given| !given.is_empty());
        if name == "show_in_panel" && given("path").is_none() && let Some(url) = given("url") {
            // Shown to the person, a page of theirs is shared with the conversation, so an agent
            // names only one it has.
            let tabs = json!({"name":"browser_tabs","arguments":{}});
            let tabs = self.browser(session, session_bound, &tabs, cancel.clone(), None).await;
            let listed = tabs["content"][0]["text"].as_str().unwrap_or_default();
            if tabs["isError"] == true {
                return tabs;
            }
            if !super::manager::lists_page(listed, url) {
                return text(format!("{url} isn't open in this conversation's browser, so nothing was shown. browser_tabs lists what is."), true);
            }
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
                "Kuvo on this machine didn't answer. Try again in a moment.",
            )
        };
        let operation = params["_meta"]["kuvo.operation"].as_str();
        let body = json!({"name":name,"arguments":params["arguments"].as_object().cloned().unwrap_or_default(),"session":session,"operation":operation});
        let mut extensions = http::Extensions::new();
        if name.starts_with("vault_") && let Some(session) = session {
            extensions.insert(crate::vault::VaultToolOrigin { session: session.into(), session_bound });
        }
        if (name.starts_with("queue_") || route == "kuvo/agent-tools")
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
                            || format!("Kuvo's browser said {}.", status.as_u16()),
                            |message| format!("Kuvo's browser said: {message}"),
                        ),
                        true,
                    )
                });
            }
            // A response arrived, so the app might already have acted. Never
            // repeat this step on either browser when its outcome is unknown.
            return text(
                "Kuvo on this Mac didn't take the browser's call. Ask the user to open Kuvo, then try again.",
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

/// The pair every conversation is listed, which reaches the tools that aren't.
fn finder() -> [Value; 2] {
    [
        json!({
            "name": own_tools::FIND,
            "description": "Finds Kuvo's tools that aren't in your list and describes them: the browser, the Vault, wake-ups, sessions, projects, models, help with Kuvo, the Work Queue's labels and more. Give a tool's name or a few words for its description and arguments; with nothing, it lists them all. Run one with call_tool. Long answers include a local file path.",
            "inputSchema": {"type":"object","properties":{"query":{"type":"string","description":"Tool names or words, like \"browser\" or \"list_projects\"."}}}
        }),
        json!({
            "name": own_tools::CALL,
            "description": "Runs one of Kuvo's tools that isn't in your list (find_tools gives its name and arguments). It does just what the tool does when called directly. Long answers include a local file path.",
            "inputSchema": {"type":"object","properties":{"name":{"type":"string","description":"The tool's name, like \"browser_navigate\"."},"arguments":{"type":"object","description":"The tool's arguments."}},"required":["name"]}
        }),
    ]
}

fn hello(params: &Value, version_name: &str, note: &str) -> Value {
    let wanted = params["protocolVersion"].as_str().unwrap_or_default();
    let version = if ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]
        .contains(&wanted)
    {
        wanted
    } else {
        "2025-06-18"
    };
    json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":kuvo_store::own_tools::SERVER,"title":"Kuvo","version":version_name},"instructions":note})
}

/// What the stdio program can offer before it can reach the resident. Both tools
/// resolve the conversation and its permissions at call time, even for clients
/// that keep only the first list. Never infer the conversation's role here.
pub fn connecting(params: &Value) -> Value {
    let mut answer = hello(params, env!("CARGO_PKG_VERSION"),
        "Kuvo's tools are connecting. Use find_tools to discover them and call_tool to run one.");
    answer["capabilities"]["tools"]["listChanged"] = json!(true);
    answer
}

pub fn connecting_tools() -> Value {
    json!({"tools":finder()})
}

pub(super) fn text(words: impl Into<String>, error: bool) -> Value {
    json!({"content":[{"type":"text","text":words.into()}],"isError":error})
}
impl NativeTools for ToolServer {
    fn offers_bot_tools<'a>(&'a self, session: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(self.bot(Some(session)))
    }

    fn routes(&self, bot: bool) -> String {
        self.routes_for(bot)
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
                    let note = self.tool_list(session, cancel).await.1;
                    hello(params, &self.version, &note)
                }
                "ping" => json!({}),
                "tools/list" => json!({"tools":self.listed(session, cancel).await}),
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
    fn bot_looks_use_the_picker_choices() {
        let tools = Definitions::current().unwrap().tools;
        let fields = |name: &str| &tools.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"]["properties"];
        let look = &fields("bot_change")["look"];
        assert_eq!(look["properties"]["color"]["enum"], json!(kuvo_protocol::bot_look::COLORS));
        assert_eq!(look, &fields("bot_propose")["look"]);
        assert_eq!(look, &fields("bot_propose")["bots"]["items"]["properties"]["look"]);
        for part in ["color", "shape", "face", "material"] {
            assert!(!look["properties"][part]["enum"].as_array().unwrap().is_empty());
        }
    }

    #[test]
    fn asking_tools_offer_a_short_optional_reason() {
        let tools = Definitions::current().unwrap().tools;
        for name in ["make_project", "use_limit_reset", "bot_change", "set_job", "report_problem", "browser_sign_in"] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            let schema = &tool["inputSchema"];
            assert_eq!(schema["properties"]["why"]["type"], "string", "{name}");
            assert_eq!(schema["properties"]["why"]["maxLength"], 200, "{name}");
            assert!(!schema["required"].as_array().is_some_and(|fields| fields.contains(&json!("why"))));
            assert!(tool["description"].as_str().unwrap().contains("why"), "{name}");
        }
    }

    #[tokio::test]
    async fn group_chats_require_the_resident_feature() {
        let home = tempfile::tempdir().unwrap();
        let server = ToolServer::new(home.path().into(), false).unwrap();
        for enabled in [false, true] {
            if enabled { server.group_chats_enabled.set(true).unwrap(); }
            let (tools, guide) = server.tool_list(Some("ses_bot"), CancellationToken::new()).await;
            assert_eq!(guide.contains("group_chat_open"), enabled);
            for name in own_tools::GROUP_CHAT_TOOLS {
                assert_eq!(tools.iter().filter(|tool| tool["name"] == *name).count(), usize::from(enabled));
            }
        }
    }

    /// Every line a conversation can be told (group chats and the Vault too, which the box has and
    /// a server alone doesn't) stays under what each agent reads whole, with room for a line more.
    #[test]
    fn everything_a_conversation_is_told_is_read_whole() {
        let home = tempfile::tempdir().unwrap();
        let server = ToolServer::new(home.path().into(), true).unwrap();
        server.group_chats_enabled.set(true).unwrap();
        for bot in [Some(true), Some(false), None] {
            let guide = server.guide(bot, true);
            for (part, there) in [("group_chat_open", bot == Some(true)), ("vault_items", true), ("integration_list", true), ("Never ask for a password", true)] {
                assert_eq!(guide.contains(part), there, "{part}: {guide}");
            }
            let length = guide.chars().count();
            assert!(length <= 2048 - 80, "{length} characters for bot {bot:?}: {guide}");
        }
    }

    #[tokio::test]
    async fn my_asks_is_found_without_adding_to_the_standing_tool_list() {
        let home = tempfile::tempdir().unwrap();
        let server = ToolServer::new(home.path().into(), false).unwrap();
        let cancel = CancellationToken::new();
        let tools = server.listed(Some("ses_plain"), cancel.clone()).await;
        assert!(!tools.iter().any(|tool| tool["name"] == "my_asks"));
        let found = server.find(Some("ses_plain"), &json!({"query":"withdraw"}), cancel).await;
        assert!(found.to_string().contains("my_asks"));
    }

    // A conversation is told of the tools for the sessions it started, and find_tools gives them.
    #[tokio::test]
    async fn what_is_done_to_a_session_already_started_is_told_and_found() {
        let home = tempfile::tempdir().unwrap();
        let server = ToolServer::new(home.path().into(), false).unwrap();
        for bot in [false, true] {
            for name in ["switch_model", "resume_session"] {
                assert!(server.routes_for(bot).contains(name), "{name}");
            }
        }
        for name in ["switch_model", "resume_session"] {
            let found = server.find(Some("ses_plain"), &json!({"query":name}), CancellationToken::new()).await.to_string();
            assert!(found.contains(&format!("\\\"name\\\":\\\"{name}\\\"")), "{name}: {found}");
        }
    }

    /// Bots write these names into their memory and skills. (The Work Queue's have their own test,
    /// beside them.)
    #[test]
    fn tools_have_one_way_to_write_names_and_name_only_what_exists() {
        fn arguments(schema: &Value, found: &mut Vec<String>) {
            match schema {
                Value::Object(fields) => {
                    found.extend(schema["properties"].as_object().into_iter().flatten().map(|(name, _)| name.clone()));
                    let choices = schema["enum"].as_array().into_iter().flatten().filter_map(Value::as_str);
                    found.extend(choices.filter(|choice| choice.contains('_')).map(str::to_owned));
                    fields.values().for_each(|field| arguments(field, found));
                }
                Value::Array(items) => items.iter().for_each(|item| arguments(item, found)),
                _ => {}
            }
        }
        let definitions = Definitions::current().unwrap();
        let group_chats: Vec<Value> = serde_json::from_str(own_tools::GROUP_CHAT_CATALOG).unwrap();
        let mut tools = [definitions.tools, group_chats, crate::vault::tool_definitions(), finder().to_vec()].concat();
        tools.push(super::super::help::definition());
        let mut known: Vec<String> = tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect();
        known.extend(own_tools::LISTED.iter().map(|name| (*name).to_owned()));
        known.extend(["integration_list", "integration_call"].map(str::to_owned));
        for tool in &tools {
            let mut names = Vec::new();
            arguments(&tool["inputSchema"], &mut names);
            for name in &names {
                assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{}: {name}", tool["name"]);
            }
            known.extend(names);
        }
        // (What curl calls the status it prints.)
        known.push("http_code".into());
        let told = [&definitions.instructions, &definitions.routes_plain, &definitions.routes_bot, &definitions.rules, &definitions.vault_instructions];
        for text in tools.iter().map(Value::to_string).chain(told.into_iter().cloned()) {
            for word in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                let names = word.contains('_') && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                assert!(!names || known.iter().any(|name| name == word), "{word} doesn't exist: {text}");
            }
        }
    }

    #[test]
    fn agent_tools_only_describe_current_permission_modes() {
        let definitions = Definitions::current().unwrap();
        let start = definitions
            .tools
            .iter()
            .find(|tool| tool["name"] == "start_session")
            .unwrap();
        let approval = &start["inputSchema"]["properties"]["approval"];
        assert_eq!(approval["enum"], json!(["askFirst", "acceptEdits", "fullAccess"]));
        assert!(!approval["description"].as_str().unwrap().to_lowercase().contains("auto"));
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
