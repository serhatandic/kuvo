//! One sign-in at a time, on the computer that will keep its credential.
//! The client only opens the current page and returns its callback address.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(in crate::marketplace) enum ConnectionState {
    Connected,
    SigningIn,
    NotSignedIn,
    Refused,
    Away,
    Locked,
    Unavailable,
    WaitingForIntegration,
    /// That computer hasn't said yet (the page doesn't wait for it): not known to be away.
    Checking,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::marketplace) struct Connection {
    pub state: ConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// Turned off there: no agent there uses it, and `state` still says how it's signed in to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

impl Connection {
    pub fn of(state: ConnectionState) -> Self {
        Self { state, signed_in_at: None, problem: None, removed: false, off: false }
    }

    /// No agent there uses it: nothing's missing there, and nobody is asked to sign in.
    pub fn unused(&self) -> bool { self.removed || self.off }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ComputerConnection {
    pub key: String,
    pub name: String,
    #[serde(flatten)]
    pub connection: Connection,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    skipped: bool,
    /// Not picked for this sign-in (#5571): the walk passes it by.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    left_out: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Current {
    computer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    callback_computer: Option<String>,
    // OAuth page and attempt are issued by that computer; token apps have no page.
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in: Option<Value>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum FlowState {
    Running,
    Finished,
    Cancelled,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SignInAll {
    attempt: String,
    state: FlowState,
    computers: Vec<ComputerConnection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<Current>,
    #[serde(skip)]
    expires: Instant,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_pending: Option<String>,
    #[serde(skip)]
    revision: String,
    /// The computers to walk, in turn, as the walk started: its "1 of 3".
    #[serde(skip)]
    walk: Vec<String>,
}

fn walkable(row: &ComputerConnection) -> bool {
    !row.skipped && !row.left_out && !row.connection.unused()
        && matches!(row.connection.state, ConnectionState::NotSignedIn | ConnectionState::Refused | ConnectionState::WaitingForIntegration)
}

impl SignInAll {
    /// The answer, with the walk in words (#5571): the step under way and the one after it, or how
    /// it ended.
    fn answer(&self) -> Value {
        let mut value = json!(self);
        let name = |key: &str| self.computers.iter().find(|row| row.key == key).map_or_else(|| key.to_owned(), |row| row.name.clone());
        if let Some(current) = &self.current {
            let at = self.walk.iter().position(|key| *key == current.computer);
            let total = self.walk.len().max(1);
            value["step"] = json!(format!("Signing in for {} · {} of {total}", name(&current.computer), at.map_or(1, |at| at + 1)));
            let after = at.map_or(&self.walk[..0], |at| &self.walk[at + 1..]);
            if let Some(next) = after.iter().find(|key| self.computers.iter().any(|row| row.key == **key && walkable(row))) {
                value["next"] = json!(format!("Next: {}", name(next)));
            }
        }
        if self.state == FlowState::Finished {
            let (words, all_in) = self.done_words();
            value["done"] = json!(words);
            value["doneTone"] = json!(if all_in { "good" } else { "warning" });
        }
        value
    }

    /// "All signed in", or what's left and why: "2 left: refused on hetzner, skipped on lab".
    fn done_words(&self) -> (String, bool) {
        let left: Vec<&ComputerConnection> = self.computers.iter()
            .filter(|row| !row.left_out && !row.connection.unused() && row.connection.state != ConnectionState::Connected)
            .collect();
        if left.is_empty() {
            return ("All signed in".into(), true);
        }
        let mut reasons: Vec<(&str, Vec<&str>)> = Vec::new();
        for row in &left {
            let why = match row.connection.state {
                ConnectionState::Refused => "refused",
                _ if row.skipped => "skipped",
                ConnectionState::Away => "away",
                ConnectionState::Locked => "vault locked",
                ConnectionState::Unavailable | ConnectionState::WaitingForIntegration => "can’t sign in yet",
                _ => "not signed in",
            };
            match reasons.iter_mut().find(|(each, _)| *each == why) {
                Some((_, list)) => list.push(&row.name),
                None => reasons.push((why, vec![&row.name])),
            }
        }
        let parts: Vec<String> = reasons.iter().map(|(why, list)| format!("{why} on {}", checklist::names(list))).collect();
        (format!("{} left: {}", left.len(), parts.join(", ")), false)
    }
}

pub(super) type FleetFlows = Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<SignInAll>>>>>;

impl MarketplaceService {
    pub(super) async fn on_computer(
        &self,
        c: &MarketplaceComputer,
        action: &str,
        app: &InstalledApp,
        mut body: Value,
    ) -> (u16, Value) {
        if !c.available && !c.standby {
            return no(503, "That computer is away.");
        }
        if !c.supports_fleet || (app.installation.is_some() && !c.supports_app_snapshot) {
            return no(
                501,
                &format!("{} needs a newer version of Kuvo to sign in or out of integrations from here. Try again after Kuvo updates automatically.", c.name),
            );
        }
        body["revision"] = json!(if action.starts_with("remote-") { connection_revision(app) } else { duplicates::app_revision(app) });
        let act = PeerAct {
            method: "POST".into(),
            item: format!("app-connection/{action}/{}", app.id),
            body,
        };
        if c.here {
            self.connection_for_peer(&act).await
        } else {
            self.peers.forward(&c.key, act).await
        }
    }

    pub(super) async fn connection_for_peer(&self, act: &PeerAct) -> (u16, Value) {
        let Some((action, id)) = act
            .item
            .strip_prefix("app-connection/")
            .and_then(|s| s.split_once('/'))
        else {
            return no(404, MISSING);
        };
        let app = match self.require_app(id) {
            Ok(a) if act.body["revision"] == if action.starts_with("remote-") { connection_revision(&a) } else { duplicates::app_revision(&a) } => a,
            _ => return no(409, "The integration is waiting to reach this computer."),
        };
        if app.auth == "open" && !matches!(action, "remote-connection" | "remote-turn-off" | "remote-turn-on") {
            return no(400, "This integration does not need a sign-in.");
        }
        let b = &act.body;
        let result = match action {
            "connection" | "remote-connection" => return (200, json!(self.connections.fleet_connection_details(&app).await)),
            "remote-turn-off" | "remote-turn-on" => return self.switch_here(&app, action == "remote-turn-on").await
                .map_or_else(|answer| answer, |connection| (200, json!(connection))),
            "remote-start" if app.auth == "oauth" => {
                let Some(port) = b["port"].as_u64().and_then(|p| u16::try_from(p).ok()) else { return no(400, "The browser return address is missing."); };
                self.connections.start_sign_in_at(&app, port).await
            }
            "remote-finish" if app.auth == "oauth" => match self.connections.finish_remote_sign_in(&app, str_at(b,"attempt"), b).await {
                Ok(problems) => Ok(json!({"connection":self.connections.connection_state(&app).await,"problems":problems})),
                Err(e) => Err(e),
            },
            "remote-sign-out" => match self.connections.disconnect(&app).await {
                Ok(()) => Ok(json!({"connection":self.connections.connection_state(&app).await,"problems":self.connections.project_apps(None).await})),
                Err(e) => Err(e),
            },
            "start" if app.auth == "oauth" => self.connections.start_sign_in(&app).await,
            "status" | "remote-status" if app.auth == "oauth" => {
                self.connections.sign_in_status(&app, str_at(b, "attempt")).await
            }
            "cancel" | "remote-cancel" if app.auth == "oauth" => self
                .connections
                .cancel_sign_in(&app, str_at(b, "attempt"))
                .map(|()| json!({})),
            _ => return no(400, "Choose a sign-in action for this integration."),
        };
        result.map_or_else(conn_pair, |v| (200, v))
    }

    pub(super) async fn sign_in_on(&self, app: &InstalledApp, computer: &str) -> (u16, Value) {
        let Some(c) = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == computer) else { return no(404, "That computer is no longer in your setup."); };
        if app.auth != "oauth" { return no(400, "This integration takes a token: paste it on the sign-in sheet."); }
        if c.here {
            return self.connections.start_sign_in(app).await.map_or_else(conn_pair, |v| (200, v));
        }
        if !c.supports_remote_sign_in { return no(409, &format!("{} can be signed in from here once Kuvo updates.", c.name)); }
        let Some(port) = self.connections.relay_port() else { return no(503, "The sign-in return service is starting."); };
        let (status, answer) = self.on_computer(&c, "remote-start", app, json!({"port":port})).await;
        if status != 200 { return (status, answer); }
        match self.connections.keep_remote_flow(app, c.key, self.peers.clone(), &answer).await {
            Ok(()) => (200, answer),
            Err(e) => conn_pair(e),
        }
    }

    pub(super) async fn sign_out_on(&self, app: &InstalledApp, computer: &str) -> (u16, Value) {
        let Some(c) = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == computer) else { return no(404, "That computer is no longer in your setup."); };
        if !c.supports_remote_sign_in { return no(409, &format!("{} can be signed out from here once Kuvo updates.", c.name)); }
        self.on_computer(&c, "remote-sign-out", app, json!({})).await
    }

    pub(super) async fn callback_status(&self, app: &InstalledApp, attempt: &str) -> (u16, Value) {
        if let Some(reply) = self.connections.remote_action(app, attempt, "status", None).await { return reply; }
        self.connections.sign_in_status(app, attempt).await.map_or_else(conn_pair, |v| (200,v))
    }

    pub(super) async fn callback_cancel(&self, app: &InstalledApp, attempt: &str) -> (u16, Value) {
        if let Some((status, value)) = self.connections.remote_action(app, attempt, "cancel", None).await {
            return if status == 200 { (200,json!({"state":"cancelled"})) } else { (status,value) };
        }
        self.connections.cancel_sign_in(app, attempt).map_or_else(conn_pair, |()| (200,json!({"state":"cancelled"})))
    }

    pub(super) async fn callback_finish(&self, app: &InstalledApp, attempt: &str, address: &str) -> (u16, Value) {
        if let Some(reply) = self.connections.remote_action(app, attempt, "finish", Some(address)).await { return reply; }
        match self.connections.finish_sign_in(app, attempt, address).await {
            Ok(problems) => (200, json!({"connection":self.connections.connection_state(app).await,"problems":problems})),
            Err(e) => conn_pair(e),
        }
    }

    /// How a computer stands that isn't asked: it's away, or its Kuvo is from before it could say.
    fn never_asked(app: &InstalledApp, c: &MarketplaceComputer) -> Option<ConnectionState> {
        if !c.present { return Some(ConnectionState::Away); }
        (!c.available || !c.supports_fleet || (app.auth == "open" && !c.supports_switch) || (app.installation.is_some() && !c.supports_app_snapshot))
            .then_some(ConnectionState::Unavailable)
    }

    async fn computer_connection(&self, app: &InstalledApp, c: &MarketplaceComputer) -> Connection {
        let state = if let Some(state) = Self::never_asked(app, c) {
            state
        } else {
            let (status, value) = self.on_computer(c, if c.supports_remote_sign_in { "remote-connection" } else { "connection" }, app, json!({})).await;
            match status {
                200 => {
                    return serde_json::from_value(value).unwrap_or(Connection::of(ConnectionState::Unavailable));
                }
                409 => ConnectionState::WaitingForIntegration,
                _ => ConnectionState::Unavailable,
            }
        };
        Connection::of(state)
    }

    pub(super) async fn all_connections(&self, app: &InstalledApp) -> Vec<ComputerConnection> {
        self.connections_within(app, None, None).await
    }

    /// Each computer's sign-in as the page shows it: another computer that doesn't answer within
    /// `wait` is still being checked (the page reads it again), so the page never waits on it.
    /// `just`: what one computer answered to a change made there (its key). Then no computer is
    /// asked anything: each other one is as it last said it was, or still being checked.
    pub(super) async fn connections_within(&self, app: &InstalledApp, wait: Option<std::time::Duration>, just: Option<&(String, Connection)>) -> Vec<ComputerConnection> {
        // (This computer first, then the others in the setup's order: every row lists them so.)
        let mut computers = self.peers.computers(&self.computer_name);
        computers.sort_by_key(|c| !c.here);
        futures_util::future::join_all(computers.iter().map(|c| async move {
            if c.standby {
                return ComputerConnection {
                    key: c.key.clone(),
                    name: c.name.clone(),
                    connection: self.last_said(app, c).unwrap_or_else(|| Connection::of(ConnectionState::Checking)),
                    skipped: false,
                    left_out: false,
                };
            }
            let known = just.filter(|_| !c.here).map(|(key, connection)| {
                if *key == c.key { return connection.clone(); }
                self.last_said(app, c).unwrap_or_else(|| Connection::of(Self::never_asked(app, c).unwrap_or(ConnectionState::Checking)))
            });
            let asked = async {
                let connection = self.computer_connection(app, c).await;
                if !c.here { self.heard(app, c, &connection); }
                connection
            };
            let connection = match (known, wait.filter(|_| !c.here)) {
                (Some(known), _) => known,
                (None, Some(wait)) => tokio::time::timeout(wait, asked).await.unwrap_or(Connection::of(ConnectionState::Checking)),
                (None, None) => asked.await,
            };
            ComputerConnection {
                key: c.key.clone(),
                name: c.name.clone(),
                connection,
                skipped: false,
                left_out: false,
            }
        }))
        .await
    }

    /// Each integration's credential where a computer keeps one, one per integration per computer
    /// (#5638): what the Vault lists, managed in Integrations. This computer's first, then the
    /// others' in the setup's order; an away computer's isn't known, so isn't listed. Only what's
    /// kept where: no credential crosses.
    pub(super) async fn kept_tokens(&self) -> (u16, Value) {
        let apps: Vec<InstalledApp> = match self.read_state() {
            Ok(state) => state.apps.into_iter().filter(|app| app.auth != "open" && app.vault_header.is_none()).collect(),
            Err(no) => return no,
        };
        let roster = self.peers.computers(&self.computer_name);
        let each = futures_util::future::join_all(apps.iter().map(|app| async move { (app, self.all_connections(app).await) })).await;
        let mut tokens = Vec::new();
        for (app, computers) in each {
            for row in computers {
                // (Kept where its vault has it: `signedInAt` is said only then. A refusal with
                // nothing kept, or a sign-in again under way over one kept, is said by its state.)
                if row.connection.removed || row.connection.signed_in_at.is_none() { continue; }
                let refused = row.connection.state == ConnectionState::Refused;
                let here = roster.iter().any(|c| c.key == row.key && c.here);
                let mut token = json!({"app":app.id,"title":app.title,"auth":app.auth,"computer":row.key,"computerName":row.name,"here":here});
                if here && let Some(item) = self.connections.kept_token_item(app).await { token["item"] = json!(item); }
                if refused { token["refused"] = json!(true); }
                if let Some(logo) = self.logo_route(app) { token["logo"] = json!(logo); }
                tokens.push(token);
            }
        }
        (200, json!({"tokens": tokens}))
    }

    pub(super) async fn fleet_connections(&self, app: &InstalledApp) -> (u16, Value) {
        if app.auth == "open" {
            return no(400, "This integration does not need a sign-in.");
        }
        let computers = self.all_connections(app).await;
        // This is a level-triggered notice: a previously away computer is offered as
        // soon as it answers, even after a client or coordinator restart.
        let offered: Vec<_> = computers
            .iter()
            .filter(|c| {
                !c.connection.unused() && matches!(
                    c.connection.state,
                    ConnectionState::NotSignedIn | ConnectionState::Refused
                )
            })
            .map(|c| &c.key)
            .collect();
        (200, json!({"computers": computers, "offered": offered}))
    }

    pub(super) async fn sign_in_all(&self, app: &InstalledApp, body: &Value) -> (u16, Value) {
        if app.auth == "open" {
            return no(400, "This integration does not need a sign-in.");
        }
        let action = str_at(body, "action");
        let handle = {
            let mut flows = self.fleet_flows.lock().unwrap_or_else(|e| e.into_inner());
            let ids = self
                .read_state()
                .map(|s| s.apps.into_iter().map(|a| a.id).collect::<HashSet<_>>())
                .unwrap_or_default();
            flows.retain(|id, flow| ids.contains(id) || Arc::strong_count(flow) > 1);
            flows.entry(app.id.clone()).or_default().clone()
        };
        let mut slot = handle.lock().await;
        let now = Instant::now();
        if slot
            .as_ref()
            .is_some_and(|f| f.expires <= now || f.revision != connection_revision(app))
        {
            *slot = None;
        }
        if action == "start" {
            // Only the computers picked, where the client says which (an older one walks them all).
            let picked: Option<HashSet<&str>> = body["computers"].as_array().map(|list| list.iter().filter_map(Value::as_str).collect());
            if let Some(flow) = slot.as_ref().filter(|f| f.state == FlowState::Running) {
                // (One under way for other computers: it isn't taken for the ones picked now.)
                let walking: HashSet<&str> = flow.walk.iter().map(String::as_str).collect();
                if picked.as_ref().is_some_and(|picked| *picked != walking) {
                    return no(409, "A sign-in for this integration is already under way. Finish or stop it first.");
                }
                return (200, flow.answer());
            }
            let mut computers = self.all_connections(app).await;
            for row in &mut computers {
                row.left_out = picked.as_ref().is_some_and(|picked| !picked.contains(row.key.as_str()));
            }
            let walk = computers.iter().filter(|row| walkable(row)).map(|row| row.key.clone()).collect();
            let mut flow = SignInAll {
                attempt: random_uuid_v4(),
                state: FlowState::Running,
                computers,
                current: None,
                cancel_pending: None,
                expires: now + Duration::from_secs(30 * 60),
                revision: connection_revision(app),
                walk,
            };
            self.advance_sign_in(app, &mut flow).await;
            let answer = flow.answer();
            *slot = Some(flow);
            return (200, answer);
        }
        let Some(flow) = slot
            .as_mut()
            .filter(|f| f.attempt == str_at(body, "attempt"))
        else {
            return no(404, "That sign-in has ended. Start again.");
        };
        flow.expires = now + Duration::from_secs(30 * 60);
        if flow.state != FlowState::Running {
            return (200, flow.answer());
        }
        let Some(current) = flow.current.clone() else {
            if action == "cancel" {
                flow.state = FlowState::Cancelled;
            } else if action == "next" {
                self.advance_sign_in(app, flow).await;
            } else {
                return no(400, "Choose a sign-in action.");
            }
            return (200, flow.answer());
        };
        let computer = self
            .peers
            .computers(&self.computer_name)
            .into_iter()
            .find(|c| c.key == current.computer);
        let attempt = current
            .sign_in
            .as_ref()
            .and_then(|s| s["attempt"].as_str())
            .unwrap_or("");
        let row = flow
            .computers
            .iter_mut()
            .find(|c| c.key == current.computer)
            .expect("current computer is in the list");
        if action == "cancel" || action == "skip" {
            if action == "skip" && body["computer"] != current.computer {
                return (200, flow.answer());
            }
            if let Some(c) = &computer
                && current.sign_in.is_some()
            {
                let (status, _result) = if let Some(reply) = self.connections.remote_action(app, attempt, "cancel", None).await { reply }
                    else { self.on_computer(c, "cancel", app, json!({"attempt":attempt})).await };
                if status != 200 && status != 404 {
                    flow.cancel_pending = Some(current.computer.clone());
                }
            } else if current.sign_in.is_some() {
                flow.cancel_pending = Some(current.computer.clone());
            }
            flow.current = None;
            if action == "cancel" {
                flow.state = FlowState::Cancelled;
            } else {
                row.skipped = true;
                if let Some(c) = &computer {
                    row.connection = self.computer_connection(app, c).await;
                } else {
                    row.connection.state = ConnectionState::Away;
                }
                self.advance_sign_in(app, flow).await;
            }
            return (200, flow.answer());
        }
        if action != "next" {
            return no(400, "Choose a sign-in action.");
        }
        // The browser return can reach this computer (new peers) or the target's
        // existing /finish route (earlier peers). Progress only advances when
        // the target reports its completed attempt.
        if body["computer"] != current.computer {
            return (200, flow.answer());
        }
        if let Some(c) = &computer
            && c.available
        {
            if current.sign_in.is_some() {
                let (status, result) = if let Some(reply) = self.connections.remote_action(app, attempt, "status", None).await { reply }
                    else { self.on_computer(c, "status", app, json!({"attempt":attempt})).await };
                if status == 200 && result["state"] != "connected" {
                    return (200, flow.answer());
                }
                row.connection = self.computer_connection(app, c).await;
                if row.connection.state == ConnectionState::Refused
                    || (status != 200 && row.connection.state != ConnectionState::Connected)
                {
                    // End an expired/refused attempt rather than leaving an unresumable flow.
                    row.skipped = true;
                }
            } else {
                row.connection = self.computer_connection(app, c).await;
                if matches!(
                    row.connection.state,
                    ConnectionState::NotSignedIn | ConnectionState::Refused
                ) {
                    return (200, flow.answer());
                }
            }
        } else {
            row.connection.state = ConnectionState::Away;
        }
        flow.current = None;
        self.advance_sign_in(app, flow).await;
        (200, flow.answer())
    }

    async fn advance_sign_in(&self, app: &InstalledApp, flow: &mut SignInAll) {
        let computers = self.peers.computers(&self.computer_name);
        for row in &mut flow.computers {
            if row.skipped || row.left_out || row.connection.unused() {
                continue;
            }
            // A computer may have been signed in or opted out since the
            // preceding page opened. Read its current state before each page.
            if !matches!(row.connection.state, ConnectionState::NotSignedIn | ConnectionState::Refused | ConnectionState::WaitingForIntegration) {
                continue;
            }
            let Some(computer) = computers.iter().find(|c| c.key == row.key && c.available) else {
                row.connection.state = ConnectionState::Away;
                continue;
            };
            row.connection = self.computer_connection(app, computer).await;
            if row.connection.unused() || !matches!(row.connection.state, ConnectionState::NotSignedIn | ConnectionState::Refused) {
                continue;
            }
            let sign_in = if app.auth == "oauth" {
                let (status, value) = if computer.supports_remote_sign_in {
                    self.sign_in_on(app, &computer.key).await
                } else {
                    self.on_computer(computer, "start", app, json!({})).await
                };
                if status != 200 {
                    row.connection.problem = value["message"].as_str().map(str::to_owned);
                    if status == 409 {
                        // Conflicts can also mean a damaged vault or another local
                        // failure. Only await replication if the target confirms it.
                        let actual = self.computer_connection(app, computer).await;
                        if matches!(actual.state, ConnectionState::WaitingForIntegration | ConnectionState::Connected) {
                            if actual.state == ConnectionState::Connected {
                                row.connection.problem = None;
                            }
                            row.connection = actual;
                        } else {
                            row.connection.state = ConnectionState::Unavailable;
                        }
                    } else {
                        row.connection.state = if status == 423 { ConnectionState::Locked } else { ConnectionState::Unavailable };
                    }
                    continue;
                }
                Some(value)
            } else {
                None
            };
            row.connection.problem = None;
            let callback_computer = sign_in.as_ref().map(|_| {
                if computer.supports_remote_sign_in {
                    computers.iter().find(|c| c.here).map_or_else(|| row.key.clone(), |c| c.key.clone())
                } else { row.key.clone() }
            });
            if sign_in.is_some() {
                row.connection.state = ConnectionState::SigningIn;
            }
            flow.current = Some(Current {
                computer: row.key.clone(),
                callback_computer,
                sign_in,
            });
            return;
        }
        if !flow
            .computers
            .iter()
            .any(|r| !r.skipped && !r.left_out && r.connection.state == ConnectionState::WaitingForIntegration)
        {
            flow.state = FlowState::Finished;
        }
    }
}

/// Only changes affecting an actual grant invalidate an in-progress sign-in.
/// A rename or other presentation metadata can replicate independently.
pub(in crate::marketplace) fn connection_revision(app: &InstalledApp) -> String {
    if app.vault_header.is_some() { return super::duplicates::app_revision(app); }
    sha256_hex(crate::config::sorted_json(&json!([app.id,app.url,app.auth,app.headers,app.installation])).as_bytes())
}
