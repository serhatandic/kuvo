//! Presentation of machine-local connection facts; no credential or OAuth data
//! crosses this boundary. Returning-computer reminders are kept by the resident.
use super::*;
use fleet::{ComputerConnection, ConnectionState};

#[derive(Default)]
pub(super) struct ReminderBook {
    away: HashSet<String>,
    returned: HashSet<String>,
    later: HashSet<String>,
}

impl MarketplaceService {
    pub(in crate::marketplace) fn observe_presence(&self) {
        let _ = self.observed_computers();
    }

    // Standing can become away from the clock, even without another peer
    // watch event. Observe the same roster as each checklist/connection read,
    // serializing observations so stale snapshots cannot reset a dismissal.
    pub(super) fn observed_computers(&self) -> Vec<MarketplaceComputer> {
        let mut book = self.reminders.lock().unwrap_or_else(|e| e.into_inner());
        let computers = self.peers.computers(&self.computer_name);
        if !self.peers.presence_known() { return computers; }
        let ids: HashSet<_> = computers.iter().map(|c| c.key.clone()).collect();
        book.away.retain(|id| ids.contains(id));
        book.returned.retain(|id| ids.contains(id));
        book.later.retain(|id| ids.contains(id));
        for c in computers.iter().filter(|c| !c.here) {
            if !c.present {
                book.away.insert(c.key.clone());
                book.returned.remove(&c.key);
                book.later.remove(&c.key);
            } else if book.away.remove(&c.key) {
                book.returned.insert(c.key.clone());
            }
        }
        computers
    }

    pub(super) async fn checklist_card(&self, app: &InstalledApp, card: &mut Value) {
        if app.auth == "open" { return; }
        let rows = self.all_connections(app).await;
        let roster = self.peers.computers(&self.computer_name);
        let count = rows.iter().filter(|row| row.connection.state == ConnectionState::Connected).count();
        let of = rows.len();
        let words = if count == of && of > 0 {
            "Signed in everywhere".to_owned()
        } else {
            format!("Signed in on {count} of {of} computers")
        };
        let offered = rows.iter().filter(|row| matches!(row.connection.state, ConnectionState::NotSignedIn | ConnectionState::Refused)
            && !row.connection.removed).count();
        card["signIns"] = json!(rows.iter().map(|row| sign_in_row(row, roster.iter().find(|c| c.key == row.key), app.auth == "token")).collect::<Vec<_>>());
        card["signedIn"] = json!({"count":count,"of":of,"words":words});
        let refused = rows.iter().any(|row| row.connection.state == ConnectionState::Refused);
        card["status"] = json!({"words":words,"tone":if count == of {"good"} else if refused {"warning"} else {"quiet"}});
        if offered > 0 {
            if let Some(actions) = card["checklistActions"].as_array_mut() {
                let title = if offered == 1 { "Sign In on 1 Computer".into() } else { format!("Sign In on All {offered}") };
                actions.push(json!({"id":"sign-in-all","title":title,"count":offered}));
            }
        }
    }

    pub(super) async fn checklist_sign_in(&self, app: &InstalledApp, body: &Value) -> (u16, Value) {
        let computer = str_at(body, "computer");
        if app.auth != "token" { return self.sign_in_on(app, computer).await; }
        if !self.peers.computers(&self.computer_name).iter().any(|c| c.key == computer && c.here) {
            return no(409, "Enter the service’s token on that computer.");
        }
        match self.connections.connect_token(app, str_at(body,"token")).await {
            Ok(()) => (200, json!({"connection":self.connections.connection_state(app).await,"problems":self.connections.project_apps(None).await})),
            Err(e) => conn_pair(e),
        }
    }

    pub(super) fn reminder_notices(&self, apps: &[Value], fresh: bool) -> Vec<Value> {
        self.observe_presence();
        let mut book = self.reminders.lock().unwrap_or_else(|e| e.into_inner());
        let mut notices = Vec::new();
        if !fresh { return notices; }
        for c in self.peers.computers(&self.computer_name) {
            if !book.returned.contains(&c.key) || book.later.contains(&c.key) || !c.available { continue; }
            let missing: Vec<_> = apps.iter().filter(|app| {
                app["signedIn"]["count"].as_u64().unwrap_or(0) > 0
                    && app["signIns"].as_array().is_some_and(|rows| rows.iter().any(|row|
                        row["computer"] == c.key && row["removedHere"] != true && matches!(row["state"].as_str(), Some("not-signed-in" | "refused"))))
            }).collect();
            if missing.is_empty() {
                // Don't settle the return on a partial snapshot (replication, a
                // locked vault or an in-progress attempt may still hide a gap).
                let unresolved = |row: &Value| matches!(row["state"].as_str(), Some("away" | "cant-keep" | "vault-locked" | "signing-in"));
                let uncertain = apps.iter().any(|app| app["signIns"].as_array().is_some_and(|rows| {
                    let Some(target) = rows.iter().find(|row| row["computer"] == c.key) else { return true; };
                    if target["state"] == "signed-in" || target["removedHere"] == true { return false; }
                    unresolved(target) || rows.iter().any(unresolved)
                }));
                if !uncertain { book.returned.remove(&c.key); }
                continue;
            }
            let names = missing.iter().map(|app| str_at(app,"title")).collect::<Vec<_>>();
            let last = names.last().copied().unwrap_or("");
            let names = if names.len() == 1 { last.to_owned() } else { format!("{} and {last}", names[..names.len()-1].join(", ")) };
            let words = format!("{} is back. {} {} signed in there yet.", c.name, names, if missing.len() == 1 {"isn’t"} else {"aren’t"});
            notices.push(json!({
                "computer":c.key,"name":c.name,"words":words,
                "integrations":missing.iter().map(|app| json!({"id":app["id"],"name":app["title"]})).collect::<Vec<_>>(),
                "actions":[{"id":"sign-in","title":format!("Sign In on {}",c.name)},{"id":"later","title":"Later"}]
            }));
        }
        notices
    }

    pub(super) fn dismiss_reminder(&self, computer: &str) -> (u16, Value) {
        let mut book = self.reminders.lock().unwrap_or_else(|e| e.into_inner());
        if !book.returned.contains(computer) { return no(404,"There’s no reminder for that computer."); }
        book.later.insert(computer.to_owned());
        (200,json!({"dismissed":true}))
    }
}

fn sign_in_row(row: &ComputerConnection, computer: Option<&MarketplaceComputer>, token: bool) -> Value {
    let here = computer.is_some_and(|c| c.here);
    let (state, words, mut line, mut actions) = match row.connection.state {
        ConnectionState::Connected => ("signed-in", "Signed in", None, vec![json!({"id":"sign-out","title":"Sign Out"}),json!({"id":"sign-in-again","title":"Sign In Again"})]),
        ConnectionState::NotSignedIn => ("not-signed-in", "Not signed in", None, vec![json!({"id":"sign-in","title":"Sign In"})]),
        ConnectionState::SigningIn => ("signing-in", "Waiting for you in the browser", None, vec![]),
        ConnectionState::Refused => ("refused", "Sign-in refused", Some("The service refused the sign-in."), vec![json!({"id":"try-again","title":"Try Again"})]),
        ConnectionState::Away => ("away", "Away", Some("You’ll be reminded when this computer is back."), vec![]),
        ConnectionState::Locked => ("vault-locked", "Vault locked", Some("Unlock the vault on this computer first."), vec![]),
        ConnectionState::Unavailable => ("cant-keep", "Can’t keep sign-ins yet", Some("Update Kuvo Code on this computer first."), vec![]),
        ConnectionState::WaitingForIntegration => ("cant-keep", "Waiting for integration", Some("The integration hasn’t reached this computer yet."), vec![]),
    };
    if token {
        for action in &mut actions {
            if action["id"] == "sign-out" { continue; }
            if here {
                action["form"] = json!({"title":"Sign In","submit":"Sign In","fields":[{"id":"token","title":"Personal access token","kind":"password"}]});
            } else {
                action["enabled"] = json!(false);
                line = Some("Enter the service’s token on this computer.");
            }
        }
    }
    if !here && computer.is_some_and(|c| !c.supports_remote_sign_in) {
        for action in &mut actions { action["enabled"] = json!(false); }
        if !actions.is_empty() { line = Some("Manage this sign-in on this computer, or update Kuvo Code there."); }
    }
    let mut value = json!({"computer":row.key,"name":row.name,"here":here,"state":state,"words":words,"actions":actions});
    if row.connection.removed { value["removedHere"] = json!(true); }
    if let Some(at) = row.connection.signed_in_at { value["at"] = json!(at); }
    if let Some(line) = row.connection.problem.as_deref().or(line) { value["line"] = json!(line); }
    value
}
