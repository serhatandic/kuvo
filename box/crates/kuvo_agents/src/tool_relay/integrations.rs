//! Marketplace MCP tools share Kuvo's one server. The private projection is
//! read anew for every request; even a client holding an old tool list can't
//! call a removed or signed-out integration.
use super::{ComputerServer, ENGINE_SESSION, ServerKind, ToolRelay, integration_recovery::Recoveries};
use futures_util::{StreamExt, stream};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const PREFIX: &str = "integration_";
const LIST: &str = "integration_list";
const CALL: &str = "integration_call";
const VERSION: &str = "2025-06-18";
const MAX_REPLY: usize = 32 << 20;
const MAX_CATALOG: usize = 8 << 20;
// The agent waits for this one list, including time in line behind other listings
// and calls. A late service finishes on its own conversation's connection.
const DISCOVERY: Duration = Duration::from_millis(750);
const RELIST: Duration = Duration::from_secs(60);
// How long a refusal may take to say what it has to say.
const REFUSAL: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Slot {
    client: Option<IntegrationClient>,
    // Only late replies. Keep one through the burst of list_changed notifications
    // as other services arrive. A changed server gets an entirely new slot.
    late: Option<(Instant, Vec<Value>)>,
}
type Connection = Arc<Mutex<Slot>>;

struct Connected {
    server: ComputerServer,
    slot: Connection,
    used: Instant,
    removed: CancellationToken,
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.removed.cancel();
    }
}

#[derive(Default)]
pub(super) struct IntegrationSessions {
    connections: HashMap<(String, String), Connected>,
    pub(super) recoveries: Recoveries,
}
impl IntegrationSessions {
    fn connection(&mut self, session: &str, server: &ComputerServer) -> (Connection, CancellationToken) {
        let now = Instant::now();
        self.connections.retain(|_, connection| {
            Arc::strong_count(&connection.slot) > 1
                || now.duration_since(connection.used) < Duration::from_secs(3600)
        });
        let key = (session.to_owned(), server.name.clone());
        if !self.connections.contains_key(&key)
            && self.connections.len() >= 512
            && let Some(old) = self
                .connections
                .iter()
                .filter(|(_, c)| Arc::strong_count(&c.slot) == 1)
                .min_by_key(|(_, c)| c.used)
                .map(|(k, _)| k.clone())
        {
            self.connections.remove(&old);
        }
        let fresh = || Connected {
            server: server.clone(),
            slot: Arc::default(),
            used: now,
            removed: CancellationToken::new(),
        };
        let entry = self.connections.entry(key).or_insert_with(fresh);
        if entry.server != *server {
            *entry = fresh();
        }
        entry.used = now;
        (entry.slot.clone(), entry.removed.clone())
    }
    pub(super) fn forget(&mut self, session: &str) {
        self.connections.retain(|(owner, _), _| owner != session);
        self.recoveries.forget(session);
    }
    pub(super) fn clear(&mut self) {
        self.connections.clear();
        self.recoveries.clear();
    }
    pub(super) fn retain_current(&mut self, current: &Value) {
        self.connections.retain(|_, entry| is_current(&entry.server, current));
        self.recoveries.retain_current(current);
    }
}

/// Whether the connected-app index (`current`) still has `server` as it's set up.
pub(super) fn is_current(server: &ComputerServer, current: &Value) -> bool {
    let ServerKind::Remote { url, headers, .. } = &server.kind else {
        return false;
    };
    let entry = &current[&server.name];
    entry["url"] == *url
        && headers
            .iter()
            .all(|(name, value)| entry["headers"][name] == *value)
}

fn id(server: &ComputerServer) -> &str {
    server
        .name
        .strip_prefix("marketplace-")
        .unwrap_or(&server.name)
}
fn prefix(server: &ComputerServer) -> String {
    format!("{PREFIX}{}__", id(server))
}
/// Keep the original Marketplace action name for the adapters' approval
/// rules. The generic call has the same action whenever its arguments are
/// available; the relay also checks the original action against Blocks.
pub(crate) fn permission_action(name: &str, args: &Value) -> Option<String> {
    let named = kuvo_store::own_tools::tool(name)?;
    if named == CALL {
        let integration = args["integration"].as_str()?;
        let tool = args["tool"].as_str()?;
        return Some(format!("marketplace-{integration}_{tool}"));
    }
    let (integration, tool) = named.strip_prefix(PREFIX)?.split_once("__")?;
    Some(format!("marketplace-{integration}_{tool}"))
}
fn error(message: &str) -> Value {
    json!({"isError":true,"content":[{"type":"text","text":message}]})
}
fn definition(name: &str, description: &str, properties: Value, required: Value) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required}})
}

impl ToolRelay {
    pub(super) async fn integration_request(
        &self,
        session: &str,
        caller: Option<&str>,
        message: &Value,
    ) -> Option<Value> {
        let method = message["method"].as_str()?;
        let name = message["params"]["name"].as_str().unwrap_or_default();
        if method != "tools/list" && !(method == "tools/call" && name.starts_with(PREFIX)) {
            return None;
        }
        let directory = if session == ENGINE_SESSION {
            None
        } else {
            self.state().servers.directory(session)
        };
        let directory = match (directory, caller) {
            (Some(directory), _) => Some(directory),
            (None, Some(caller)) => {
                self.0
                    .host
                    .integration_directory(caller, session == ENGINE_SESSION)
                    .await
            }
            _ => None,
        };
        // OpenCode's shared transport lists tools without a conversation ID.
        // A call, unlike catalog discovery, must name a known conversation;
        // unknown/adopted keys must not bypass a bot's integration scope.
        if directory.is_none() && method == "tools/call" {
            return Some(error(
                "Kuvo couldn't identify the conversation's integration scope.",
            ));
        }
        let resolved_scope = directory.is_some();
        let directory = directory.unwrap_or_else(PathBuf::new);
        let servers = if resolved_scope || session == ENGINE_SESSION {
            self.0.host.integrations(&directory).await.servers
        } else {
            Vec::new()
        };
        let owner = caller.unwrap_or(session);
        let args = &message["params"]["arguments"];
        let result = if method == "tools/list" || name == LIST {
            let selected = servers
                .into_iter()
                .filter(|s| {
                    name != LIST
                        || args["integration"]
                            .as_str()
                            .is_none_or(|wanted| wanted == id(s))
                })
                .collect::<Vec<_>>();
            let discovering = method == "tools/list";
            let listed = self.integration_lists(session, owner, &directory, selected, discovering).await;
            if method == "tools/list" {
                let mut tools = vec![
                    definition(
                        LIST,
                        "Discover currently connected Kuvo integrations and their tools. Use this when a service's tools are missing from your current tool list. Long results include a file path.",
                        json!({"integration":{"type":"string","description":"Optional integration name to list"}}),
                        json!([]),
                    ),
                    definition(
                        CALL,
                        "Call a tool of a currently connected Kuvo integration. Use integration_list first for its name and argument schema; use this when the individual integration tool isn't available in your current tool list. Long results include a file path.",
                        json!({"integration":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"object"}}),
                        json!(["integration", "tool", "arguments"]),
                    ),
                ];
                for (server, definitions) in listed {
                    for mut tool in definitions {
                        let Some(raw) = tool["name"].as_str() else {
                            continue;
                        };
                        let named = format!("{}{raw}", prefix(&server));
                        // Some clients limit tool names further. The generic
                        // pair also exposes names they cannot represent.
                        if named.len() > 44
                            || !named
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                        {
                            continue;
                        }
                        tool["name"] = json!(named);
                        tools.push(tool);
                    }
                }
                json!({"tools":tools})
            } else {
                let tools = listed
                    .into_iter()
                    .map(|(server, tools)| json!({"integration":id(&server),"tools":tools}))
                    .collect::<Vec<_>>();
                json!({"content":[{"type":"text","text":json!(tools).to_string()}]})
            }
        } else {
            let target = if name == CALL {
                args["integration"]
                    .as_str()
                    .zip(args["tool"].as_str())
                    .and_then(|(wanted, tool)| {
                        servers
                            .iter()
                            .find(|s| id(s) == wanted)
                            .map(|s| (s, tool, args["arguments"].clone()))
                    })
            } else {
                servers
                    .iter()
                    .filter_map(|s| {
                        name.strip_prefix(&prefix(s))
                            .map(|tool| (s, tool, args.clone()))
                    })
                    .max_by_key(|(s, _, _)| s.name.len())
            };
            match target {
                Some((server, tool, args)) => {
                    if !self
                        .0
                        .host
                        .integration_allowed(&directory, &server.name, tool)
                        .await
                    {
                        error("This integration tool is blocked by Kuvo's settings.")
                    } else {
                        self.call_integration(owner, server, tool, args).await
                            .unwrap_or_else(|| error("The integration couldn't answer. Check its connection in Marketplace."))
                    }
                }
                None => {
                    let wanted = if name == CALL {
                        args["integration"].as_str()
                    } else {
                        name.strip_prefix(PREFIX).and_then(|rest| rest.split_once("__")).map(|(id, _)| id)
                    };
                    let off = match wanted {
                        Some(id) => self.0.host.integration_off(&directory, &format!("marketplace-{id}")).await,
                        None => None,
                    };
                    error(off.as_deref().unwrap_or(
                        "That integration isn't connected on this computer or isn't available to this conversation. Check Marketplace.",
                    ))
                }
            }
        };
        Some(result)
    }

    /// Native tools must not wait for optional services. Keep the same requests
    /// running after the first list has gone, at most eight at once. An explicit
    /// integration_list still asks for fresh tools and waits for its answers.
    async fn integration_lists(
        &self, session: &str, owner: &str, directory: &std::path::Path,
        servers: Vec<ComputerServer>, discovering: bool,
    ) -> Vec<(ComputerServer, Vec<Value>)> {
        // Bound the catalog as results arrive, even when they finish out of order.
        // A catalog too large to enumerate is still available via integration_list.
        fn within(remaining: &mut usize, tools: Vec<Value>) -> Vec<Value> {
            let size = serde_json::to_vec(&tools).map_or(usize::MAX, |bytes| bytes.len());
            if size > *remaining { return Vec::new(); }
            *remaining -= size;
            tools
        }
        let mut remaining = MAX_CATALOG;
        let deadline = tokio::time::Instant::now() + DISCOVERY;
        let mut listed = BTreeMap::new();
        let mut pending = Vec::new();
        for (index, server) in servers.into_iter().enumerate() {
            let (connection, removed) = self.state().integrations.connection(owner, &server);
            if discovering && let Ok(slot) = connection.try_lock()
                && let Some((at, tools)) = &slot.late && at.elapsed() < RELIST
            {
                listed.insert(index, (server, within(&mut remaining, tools.clone())));
                continue;
            }
            pending.push((index, server, connection, removed));
        }
        let relay = self.clone();
        let scope = Arc::new(directory.to_owned());
        let mut incoming = stream::iter(pending).map(move |(index, server, connection, removed)| {
            let relay = relay.clone();
            let scope = scope.clone();
            async move {
                // Eviction cancels both queued and in-flight discovery. A late
                // request also checks the conversation's current permissions.
                removed.run_until_cancelled(async {
                    let mut slot = connection.lock_owned().await;
                    if tokio::time::Instant::now() >= deadline
                        && !relay.0.host.integrations(&scope).await.servers.contains(&server)
                    {
                        return None;
                    }
                    let tools = if discovering && let Some((at, tools)) = &slot.late && at.elapsed() < RELIST {
                        Some(tools.clone())
                    } else {
                        slot.late = None;
                        relay.list_tools(&mut slot.client, &server).await
                    };
                    Some((index, server, slot, tools))
                }).await.flatten()
            }
        }).buffer_unordered(8).filter_map(std::future::ready);
        loop {
            let next = if discovering {
                match tokio::time::timeout_at(deadline, incoming.next()).await {
                    Ok(next) => next,
                    Err(_) => break,
                }
            } else {
                incoming.next().await
            };
            let Some((index, server, _, tools)) = next else { return listed.into_values().collect() };
            if discovering {
                if tools.is_some() {
                    self.state().integrations.recoveries.settled(session, &server);
                } else {
                    self.list_again(session, directory.to_owned(), &server);
                }
            }
            listed.insert(index, (server, within(&mut remaining, tools.unwrap_or_default())));
        }

        let (relay, session, directory) = (self.clone(), session.to_owned(), directory.to_owned());
        tokio::spawn(async move {
            loop {
                let next = tokio::select! {
                    () = relay.0.stop.cancelled() => return,
                    next = incoming.next() => next,
                };
                let Some((_, server, mut slot, tools)) = next else { return };
                let Some(tools) = tools else {
                    relay.list_again(&session, directory.clone(), &server);
                    continue;
                };
                if slot.late.is_some() { continue; }
                slot.late = Some((Instant::now(), within(&mut remaining, tools)));
                drop(slot);
                if relay.0.host.integrations(&directory).await.servers.contains(&server) {
                    let mut state = relay.state();
                    if !state.keys.contains_key(&session) { return; }
                    state.integrations.recoveries.settled(&session, &server);
                    drop(state);
                    relay.0.tools_changed.send_modify(|changes| changes.tell(std::iter::once(session.clone())));
                }
            }
        });
        listed.into_values().collect()
    }

    /// `server`'s tools, over the connection in `slot` (made where there's none).
    pub(super) async fn list_tools(&self, slot: &mut Option<IntegrationClient>, server: &ComputerServer) -> Option<Vec<Value>> {
        let result = tokio::time::timeout(Duration::from_secs(15), async {
            if slot.is_none() {
                *slot = IntegrationClient::new(&self.0.client, server).await;
            }
            let client = slot.as_mut()?;
            let mut tools = Vec::new();
            let mut params = json!({});
            let mut bytes = 0;
            let mut seen = std::collections::HashSet::new();
            loop {
                let page = client.request("tools/list", params).await?;
                bytes += serde_json::to_vec(&page).ok()?.len();
                if bytes > MAX_CATALOG {
                    return None;
                }
                tools.extend(page["tools"].as_array()?.iter().cloned());
                let Some(cursor) = page["nextCursor"].as_str() else {
                    return Some(tools);
                };
                if seen.len() >= 100 || !seen.insert(cursor.to_owned()) {
                    return None;
                }
                params = json!({"cursor":cursor});
            }
        })
        .await
        .ok()
        .flatten();
        if result.is_none() {
            *slot = None;
        }
        result
    }

    async fn call_integration(
        &self,
        owner: &str,
        server: &ComputerServer,
        name: &str,
        arguments: Value,
    ) -> Option<Value> {
        let (connection, removed) = self.state().integrations.connection(owner, server);
        let mut locked = removed.run_until_cancelled(connection.lock()).await?;
        if removed.is_cancelled() { return None; }
        let slot = &mut locked.client;
        let result = tokio::time::timeout(server.timeout, async {
            if slot.is_none() {
                *slot = IntegrationClient::new(&self.0.client, server).await;
            }
            slot.as_mut()?
                .request("tools/call", json!({"name":name,"arguments":arguments}))
                .await
        })
        .await
        .ok()
        .flatten();
        // A remote operation that may have been done is never sent again; a later
        // request can establish a new connection if this one stopped answering.
        if result.is_none() {
            *slot = None;
        }
        result
    }
}

/// The service no longer knows the session a request was made in, so it did nothing.
struct SessionOver;

/// The integration endpoint is private to the resident. Keep the remote
/// session and protocol headers here, never pass them to the coding agent.
pub(super) struct IntegrationClient {
    http: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    session: Option<String>,
    version: String,
    next_id: u64,
}
impl IntegrationClient {
    async fn new(http: &reqwest::Client, server: &ComputerServer) -> Option<Self> {
        let ServerKind::Remote { url, headers, .. } = &server.kind else {
            return None;
        };
        let mut client = Self {
            http: http.clone(),
            url: url.clone(),
            headers: headers.clone(),
            session: None,
            version: VERSION.into(),
            next_id: 0,
        };
        client.start().await?;
        Some(client)
    }
    async fn start(&mut self) -> Option<()> {
        self.session = None;
        self.version = VERSION.into();
        let initialized = self.ask("initialize", &json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"Kuvo","version":"1"}})).await.ok()??;
        self.version = initialized["protocolVersion"].as_str()?.to_owned();
        self.post(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?
            .status()
            .is_success()
            .then_some(())
    }
    fn builder(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut request = self
            .http
            .request(method, &self.url)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", &self.version);
        for (key, value) in &self.headers {
            request = request.header(key, value);
        }
        if let Some(session) = &self.session {
            request = request.header("mcp-session-id", session);
        }
        request
    }
    async fn post(&mut self, body: &Value) -> Option<reqwest::Response> {
        let answer = self
            .builder(reqwest::Method::POST)
            .json(body)
            .send()
            .await
            .ok()?;
        if answer.status().is_success() && let Some(session) = answer
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            self.session = Some(session.to_owned());
        }
        Some(answer)
    }
    /// Asks once. A service forgets a session it hasn't heard from in a while: then the request
    /// wasn't carried out, and it's asked in a new session. What that one refuses too is refused.
    async fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        if let Ok(result) = self.ask(method, &params).await {
            return result;
        }
        self.start().await?;
        self.ask(method, &params).await.ok().flatten()
    }
    async fn ask(&mut self, method: &str, params: &Value) -> Result<Option<Value>, SessionOver> {
        self.next_id += 1;
        let id = self.next_id;
        let Some(answer) = self
            .post(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await
        else {
            return Ok(None);
        };
        match answer.status() {
            // (MCP gives 404 this one meaning, whatever else the answer says. One with a result
            // was carried out all the same.)
            StatusCode::NOT_FOUND if self.session.is_some() => {
                match tokio::time::timeout(REFUSAL, Self::result(answer, id)).await {
                    Ok(Some(result)) => Ok(Some(result)),
                    _ => Err(SessionOver),
                }
            }
            status if status.is_success() => Ok(Self::result(answer, id).await),
            _ => Ok(None),
        }
    }
    async fn result(answer: reqwest::Response, id: u64) -> Option<Value> {
        let events = answer
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        let mut stream = answer.bytes_stream();
        let mut buffer = Vec::new();
        while let Some(chunk) = stream.next().await {
            buffer.extend_from_slice(&chunk.ok()?);
            if buffer.len() > MAX_REPLY {
                return None;
            }
            if events {
                // SSE events may span arbitrary chunks; decode only complete events.
                while let Some((at, width)) = event_end(&buffer) {
                    let event = std::str::from_utf8(&buffer[..at]).ok()?;
                    let data = event
                        .lines()
                        .filter_map(|line| line.strip_prefix("data:"))
                        .map(str::trim_start)
                        .collect::<Vec<_>>()
                        .join("\n");
                    if let Ok(value) = serde_json::from_str::<Value>(&data)
                        && value["id"] == id
                    {
                        return value.get("result").cloned();
                    }
                    buffer.drain(..at + width);
                }
            }
        }
        let value: Value = serde_json::from_slice(&buffer).ok()?;
        if value["id"] != id {
            return None;
        }
        value.get("result").cloned()
    }
}
impl Drop for IntegrationClient {
    fn drop(&mut self) {
        if self.session.is_some()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let request = self
                .builder(reqwest::Method::DELETE)
                .timeout(Duration::from_secs(1));
            runtime.spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}
fn event_end(buffer: &[u8]) -> Option<(usize, usize)> {
    buffer
        .windows(2)
        .position(|w| w == b"\n\n")
        .map(|at| (at, 2))
        .into_iter()
        .chain(
            buffer
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|at| (at, 4)),
        )
        .min()
}

#[cfg(test)]
mod tests {
    use super::permission_action;
    use serde_json::json;

    /// An integration's generic call is weighed as the integration's tool. (call_tool stays itself:
    /// the box weighs the tool it runs.)
    #[test]
    fn a_generic_call_is_weighed_as_the_tool_it_runs() {
        let through = json!({"name":"stop_session","arguments":{"session":"ses_x"}});
        assert_eq!(permission_action("kuvo_call_tool", &through), None);
        let integration = json!({"integration":"docs","tool":"read","arguments":{}});
        assert_eq!(permission_action("kuvo_integration_call", &integration).as_deref(), Some("marketplace-docs_read"));
        assert_eq!(permission_action("kuvo_queue_show", &json!({})), None);
    }
}
