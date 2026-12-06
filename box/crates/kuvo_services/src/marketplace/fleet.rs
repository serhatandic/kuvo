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
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct ComputerConnection {
    pub key: String,
    pub name: String,
    #[serde(flatten)]
    pub connection: Connection,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    skipped: bool,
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
}

pub(super) type FleetFlows = Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<SignInAll>>>>>;

impl MarketplaceService {
    async fn on_computer(
        &self,
        c: &MarketplaceComputer,
        action: &str,
        app: &InstalledApp,
        mut body: Value,
    ) -> (u16, Value) {
        if !c.available {
            return no(503, "That computer is away.");
        }
        if !c.supports_fleet || (app.installation.is_some() && !c.supports_app_snapshot) {
            return no(
                501,
                "Update this computer before signing in across computers.",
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
        if app.auth == "open" {
            return no(400, "This integration does not need a sign-in.");
        }
        let b = &act.body;
        let result = match action {
            "connection" | "remote-connection" => return (200, json!(self.connections.fleet_connection_details(&app).await)),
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
        if app.auth != "oauth" { return no(400, "Enter the service’s token on that computer."); }
        if c.here {
            return self.connections.start_sign_in(app).await.map_or_else(conn_pair, |v| (200, v));
        }
        if !c.supports_remote_sign_in { return no(409, "Update Kuvo on that computer to sign in for it from here."); }
        let Some(port) = self.connections.relay_port() else { return no(503, "The sign-in return service is starting."); };
        let (status, answer) = self.on_computer(&c, "remote-start", app, json!({"port":port})).await;
        if status != 200 { return (status, answer); }
        match self.connections.keep_remote_flow(app, c.key, self.peers.clone(), &answer) {
            Ok(()) => (200, answer),
            Err(e) => conn_pair(e),
        }
    }

    pub(super) async fn sign_out_on(&self, app: &InstalledApp, computer: &str) -> (u16, Value) {
        let Some(c) = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == computer) else { return no(404, "That computer is no longer in your setup."); };
        if !c.supports_remote_sign_in { return no(409, "Update Kuvo on that computer to sign out for it from here."); }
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

    async fn computer_connection(&self, app: &InstalledApp, c: &MarketplaceComputer) -> Connection {
        let state = if !c.present {
            ConnectionState::Away
        } else if !c.available || !c.supports_fleet || (app.installation.is_some() && !c.supports_app_snapshot) {
            ConnectionState::Unavailable
        } else {
            let (status, value) = self.on_computer(c, if c.supports_remote_sign_in { "remote-connection" } else { "connection" }, app, json!({})).await;
            match status {
                200 => {
                    return serde_json::from_value(value).unwrap_or(Connection {
                        state: ConnectionState::Unavailable,
                        signed_in_at: None, problem: None, removed: false,
                    });
                }
                409 => ConnectionState::WaitingForIntegration,
                _ => ConnectionState::Unavailable,
            }
        };
        Connection {
            state,
            signed_in_at: None, problem: None, removed: false,
        }
    }

    pub(super) async fn all_connections(&self, app: &InstalledApp) -> Vec<ComputerConnection> {
        let computers = self.observed_computers();
        futures_util::future::join_all(computers.iter().map(|c| async move {
            ComputerConnection {
                key: c.key.clone(),
                name: c.name.clone(),
                connection: self.computer_connection(app, c).await,
                skipped: false,
            }
        }))
        .await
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
                !c.connection.removed && matches!(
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
            if let Some(flow) = slot.as_ref().filter(|f| f.state == FlowState::Running) {
                return (200, json!(flow));
            }
            let mut flow = SignInAll {
                attempt: random_uuid_v4(),
                state: FlowState::Running,
                computers: self.all_connections(app).await,
                current: None,
                cancel_pending: None,
                expires: now + Duration::from_secs(30 * 60),
                revision: connection_revision(app),
            };
            self.advance_sign_in(app, &mut flow).await;
            let answer = json!(flow);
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
            return (200, json!(flow));
        }
        let Some(current) = flow.current.clone() else {
            if action == "cancel" {
                flow.state = FlowState::Cancelled;
            } else if action == "next" {
                self.advance_sign_in(app, flow).await;
            } else {
                return no(400, "Choose a sign-in action.");
            }
            return (200, json!(flow));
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
                return (200, json!(flow));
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
            return (200, json!(flow));
        }
        if action != "next" {
            return no(400, "Choose a sign-in action.");
        }
        // The browser return can reach this computer (new peers) or the target's
        // existing /finish route (earlier peers). Progress only advances when
        // the target reports its completed attempt.
        if body["computer"] != current.computer {
            return (200, json!(flow));
        }
        if let Some(c) = &computer
            && c.available
        {
            if current.sign_in.is_some() {
                let (status, result) = if let Some(reply) = self.connections.remote_action(app, attempt, "status", None).await { reply }
                    else { self.on_computer(c, "status", app, json!({"attempt":attempt})).await };
                if status == 200 && result["state"] != "connected" {
                    return (200, json!(flow));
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
                    return (200, json!(flow));
                }
            }
        } else {
            row.connection.state = ConnectionState::Away;
        }
        flow.current = None;
        self.advance_sign_in(app, flow).await;
        (200, json!(flow))
    }

    async fn advance_sign_in(&self, app: &InstalledApp, flow: &mut SignInAll) {
        let computers = self.peers.computers(&self.computer_name);
        for row in &mut flow.computers {
            if row.skipped || row.connection.removed {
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
            if row.connection.removed || !matches!(row.connection.state, ConnectionState::NotSignedIn | ConnectionState::Refused) {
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
            .any(|r| !r.skipped && r.connection.state == ConnectionState::WaitingForIntegration)
        {
            flow.state = FlowState::Finished;
        }
    }
}

/// Only changes affecting an actual grant invalidate an in-progress sign-in.
/// A rename or other presentation metadata can replicate independently.
pub(in crate::marketplace) fn connection_revision(app: &InstalledApp) -> String {
    sha256_hex(crate::config::sorted_json(&json!([app.id,app.url,app.auth,app.headers,app.installation])).as_bytes())
}
