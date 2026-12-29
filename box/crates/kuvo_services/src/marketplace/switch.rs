//! A service turned off or on for one computer: the one way there is, for the Marketplace page and
//! for what an agent is asked to do. Off, no agent on that computer uses it, and it stays signed
//! in. Only that computer is told, once; every other one stays as it last said it was.
use super::*;
use checklist::Auth;
use fleet::{Connection, ConnectionState, connection_revision};

/// What each other computer last said of an integration, by the integration's revision and its key.
pub(super) type LastSaid = Mutex<HashMap<(String, String), Connection>>;

/// What was turned off or on since this box started: how often, and each time as it happens, for
/// the open pages on this computer (`follow_turned`).
pub(super) struct Turns(Mutex<u64>, tokio::sync::broadcast::Sender<(u64, String, Switched)>);

impl Default for Turns {
    fn default() -> Self { Self(Mutex::default(), tokio::sync::broadcast::channel(64).0) }
}

impl Turns {
    fn tell(&self, id: &str, how: Switched) {
        let mut n = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *n += 1;
        let _ = self.1.send((*n, id.to_owned(), how));
    }

    fn follow(&self) -> (u64, tokio::sync::broadcast::Receiver<(u64, String, Switched)>) {
        let n = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (*n, self.1.subscribe())
    }
}

#[derive(Clone)]
pub(super) enum Switched {
    /// A shared one: the computer it was done on, and how it stands there now.
    Shared(String, Connection),
    /// A server in one computer's own settings: its card now, where that computer says it.
    Server(Value),
}

/// "Off on hetzner", for the row and its page, and whether that's everywhere. `off` of `of`
/// computers: one that hasn't said is never counted as off.
pub(super) fn off_words(off: &[&str], of: usize) -> Option<Value> {
    let words = match off {
        [] => return None,
        off if off.len() == of => "Off".to_owned(),
        [one] => format!("Off on {one}"),
        off => format!("Off on {} of {of} computers", off.len()),
    };
    Some(json!({ "words": words, "everywhere": off.len() == of }))
}

/// Turn Off or Turn On, as a computer's row or the page's menu offers it.
fn action(on: bool) -> Value {
    if on { json!({ "id": "turn-on", "title": "Turn On" }) } else { json!({ "id": "turn-off", "title": "Turn Off" }) }
}

impl MarketplaceService {
    pub(super) fn heard(&self, app: &InstalledApp, computer: &MarketplaceComputer, connection: &Connection) {
        self.last_said.lock().unwrap_or_else(|e| e.into_inner()).insert((connection_revision(app), computer.key.clone()), connection.clone());
    }

    /// Which services without a sign-in are off on `computer`, as it says with its own servers: known
    /// from then on without asking it for each.
    pub(in crate::marketplace) fn heard_with_its_own(&self, computer: &MarketplaceComputer, off: &Value) {
        if !computer.supports_switch { return; }
        let Ok(state) = self.read_state() else { return };
        let mut said = self.last_said.lock().unwrap_or_else(|e| e.into_inner());
        for app in state.apps.iter().filter(|app| app.auth == "open") {
            let off = off.as_array().is_some_and(|ids| ids.iter().any(|id| *id == app.id.as_str()));
            let known = said.entry((connection_revision(app), computer.key.clone())).or_insert_with(|| Connection::of(ConnectionState::Connected));
            known.off = off;
        }
    }

    pub(super) fn last_said(&self, app: &InstalledApp, computer: &MarketplaceComputer) -> Option<Connection> {
        if !computer.present && !computer.standby { return None; }
        self.last_said.lock().unwrap_or_else(|e| e.into_inner()).get(&(connection_revision(app), computer.key.clone())).cloned()
    }

    /// Off or on: a shared one on `computer` (this one, unless named), a server where it's kept.
    pub(super) async fn switch(&self, id: &str, computer: Option<&str>, on: bool) -> Result<Switched, (u16, Value)> {
        let computers = self.peers.computers(&self.computer_name);
        if let Some((at, server)) = custom::local_id(id) {
            let answer = self.local_on(at, if on { "turn-on-local" } else { "turn-off-local" }, json!({ "server": server })).await;
            // COMPAT(2027-03-24): a computer from before this doesn't know the words. Goes with
            // the last supported one.
            if answer.0 == 404 && let Some(other) = computers.iter().find(|other| other.key == at && !other.here) { return Err(older(&other.name)); }
            if answer.0 != 200 { return Err(answer); }
            let server = Switched::Server(answer.1.get("card").cloned().unwrap_or_default());
            self.switched(id, server.clone());
            return Ok(server);
        }
        let app = self.require_app(id)?;
        let Some(target) = computers.into_iter().find(|other| computer.map_or(other.here, |key| other.key == key)) else {
            return Err(no(404, "That computer is no longer in your setup."));
        };
        let connection = if target.here { self.switch_here(&app, on).await? } else { self.switch_there(&app, &target, on).await? };
        Ok(Switched::Shared(target.key, connection))
    }

    /// On this computer, asked from here or by another of the person's.
    pub(super) async fn switch_here(&self, app: &InstalledApp, on: bool) -> Result<Connection, (u16, Value)> {
        let turned = if on { self.connections.enable_here(app).await } else { self.connections.turn_off_here(app).await };
        turned.map_err(conn_pair)?;
        let connection = self.connections.fleet_connection_details(app).await;
        if let Some(here) = self.peers.computers(&self.computer_name).into_iter().find(|computer| computer.here) {
            self.switched(&app.id, Switched::Shared(here.key, connection.clone()));
        }
        Ok(connection)
    }

    async fn switch_there(&self, app: &InstalledApp, computer: &MarketplaceComputer, on: bool) -> Result<Connection, (u16, Value)> {
        let name = &computer.name;
        if !computer.present && !computer.standby { return Err(no(503, &format!("{name} is away. Try again when it’s back."))); }
        if !(computer.available || computer.standby) || !computer.supports_switch { return Err(older(name)); }
        let (status, answer) = self.on_computer(computer, if on { "remote-turn-on" } else { "remote-turn-off" }, app, json!({})).await;
        if status == 200 && let Ok(connection) = serde_json::from_value::<Connection>(answer) {
            self.heard(app, computer, &connection);
            self.switched(&app.id, Switched::Shared(computer.key.clone(), connection.clone()));
            return Ok(connection);
        }
        // (It may have done it and its answer got lost: what it last said doesn't hold any more.)
        self.last_said.lock().unwrap_or_else(|e| e.into_inner()).remove(&(connection_revision(app), computer.key.clone()));
        Err(match status {
            409 => no(409, &format!("{name} isn’t ready for this yet. Try again in a moment.")),
            _ => no(503, &format!("{name} didn’t answer. Try again.")),
        })
    }

    /// Every open page says so at once, and a card in a conversation that's about it too.
    pub(super) fn switched(&self, id: &str, how: Switched) {
        self.turns.tell(id, how);
        if let Some(proposals) = self.proposals.get() { proposals.changed(); }
    }

    /// A server in this computer's own settings, turned off or on as another computer asked.
    pub(super) fn server_switched(&self, server: &str, mut card: Value) {
        let Some(here) = self.peers.computers(&self.computer_name).into_iter().find(|computer| computer.here) else { return };
        if card.is_object() { crate::marketplace::integrations::identify(&mut card, &here, server); }
        self.switched(&format!("local:{}:{server}", here.key), Switched::Server(card));
    }

    /// What an open page follows: how often something was turned off or on (`n`), then each time what
    /// it was, with its page and row as they are then. It's told by this computer alone, to the
    /// clients connected to it: no other computer is asked for it (`as_it_is`).
    pub(super) fn follow_turned(self: Arc<Self>) -> impl futures_util::Stream<Item = Value> + Send + 'static {
        use tokio::sync::broadcast::error::RecvError;
        let (n, mut turns) = self.turns.follow();
        async_stream::stream! {
            yield json!({ "n": n });
            loop {
                let (n, id, how) = match turns.recv().await {
                    Ok(turn) => turn,
                    // (The page sees `n` skip, and reads again.)
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                };
                let mut line = self.as_it_is(&id, how).await.unwrap_or_else(|_| json!({}));
                line["n"] = json!(n);
                line["id"] = json!(id);
                yield line;
            }
        }
    }

    /// Turn Off and Turn On by the page's address: a shared one's id, or one computer's own server.
    pub(super) async fn turn_named(&self, raw: Option<&str>, body: &Value, on: bool) -> (u16, Value) {
        match decode_uri_component(raw.unwrap_or("")).filter(|id| custom::local_id(id).is_some() || is_item_id(id)) {
            Some(id) => self.turn(&id, body, on).await,
            None => no(400, "That item name isn’t valid."),
        }
    }

    /// The page's Turn Off and Turn On: the change, and the integration's page and row as they are
    /// now, so nothing is read again for it.
    pub(super) async fn turn(&self, id: &str, body: &Value, on: bool) -> (u16, Value) {
        match self.switch(id, opt(body, "computer"), on).await {
            Ok(how) => self.as_it_is(id, how).await.map_or_else(|answer| answer, |shown| (200, shown)),
            Err(answer) => answer,
        }
    }

    /// Its page and row after that, with the other computers as they last said they were: none is
    /// asked (`connections_within`, given what one just said).
    async fn as_it_is(&self, id: &str, how: Switched) -> Result<Value, (u16, Value)> {
        let card = match how {
            Switched::Shared(computer, connection) => self.installed_card(&self.require_app(id)?, None, Some(&(computer, connection))).await,
            // COMPAT(2027-03-24): a computer from before this turns its server off without saying
            // how it stands: the page is read again. Goes with the last supported one.
            Switched::Server(Value::Null) => return Ok(json!({})),
            Switched::Server(mut card) => { card["about"] = about::integration(&card); card }
        };
        Ok(json!({ "app": card, "row": page::integration(&card) }))
    }

    /// An installed integration's page.
    pub(super) async fn installed_card(&self, app: &InstalledApp, focus: Option<&str>, just: Option<&(String, Connection)>) -> Value {
        let mut card = self.app_card(app, true, true, None).await;
        if app.auth == "open" { self.open_computers(app, &mut card, just).await; } else { self.checklist_card(app, &mut card, focus, just).await; }
        // (A computer being checked, or still receiving the integration: read again for it.)
        if checklist::settling(&card) { card["readAgainIn"] = json!(1000); }
        card["about"] = about::integration(&card);
        card
    }

    /// Where a service that asks for no sign-in is on, with more than one computer: each says so
    /// itself, as its page is opened.
    async fn open_computers(&self, app: &InstalledApp, card: &mut Value, just: Option<&(String, Connection)>) {
        let roster = self.peers.computers(&self.computer_name);
        if roster.len() < 2 {
            if self.installations.off_here(app) { card["off"] = json!(off_words(&[self.computer_name.as_str()], 1)); }
            return;
        }
        let rows = self.connections_within(app, Some(PAGE_WAIT), just).await;
        let mut values: Vec<Value> = rows.iter().map(|row| checklist::sign_in_row(row, roster.iter().find(|c| c.key == row.key), Auth::Open)).collect();
        self.offer_switches(&rows, &roster, &mut values);
        card["signIns"] = json!(values);
        note_off(card, &rows);
    }

    /// The list's services without a sign-in: here, and on the others as they've just said
    /// (`elsewhere`, by the service).
    pub(super) fn open_off(&self, apps: &[InstalledApp], elsewhere: &HashMap<String, Vec<String>>, cards: &mut [Value]) {
        let of = self.peers.computers(&self.computer_name).len();
        for app in apps.iter().filter(|app| app.auth == "open") {
            let here = self.installations.off_here(app).then_some(&self.computer_name);
            let off: Vec<&str> = here.into_iter().chain(elsewhere.get(&app.id).into_iter().flatten()).map(String::as_str).collect();
            let Some(words) = off_words(&off, of) else { continue };
            if let Some(card) = cards.iter_mut().find(|card| card["id"] == app.id.as_str() && card["installed"] == true) { card["off"] = words; }
        }
    }

    /// Each row's Turn Off or Turn On, where there's more than one computer to choose from (one
    /// alone is switched from the page's own menu).
    pub(super) fn offer_switches(&self, rows: &[fleet::ComputerConnection], roster: &[MarketplaceComputer], values: &mut [Value]) {
        if rows.len() < 2 { return; }
        for (row, value) in rows.iter().zip(values) {
            let connected = row.connection.state == ConnectionState::Connected && !row.connection.unused();
            let Some(computer) = roster.iter().find(|c| c.key == row.key).filter(|_| connected || row.connection.off) else { continue };
            let mut offered = action(row.connection.off);
            if !computer.here && !computer.supports_switch {
                offered["enabled"] = json!(false);
                offered["why"] = json!(format!("Once Kuvo updates on {}", computer.name));
            }
            if let Some(actions) = value["actions"].as_array_mut() { actions.insert(0, offered); }
        }
    }

    /// The page's own menu: this computer's, named where there are others.
    pub(super) fn switch_from_menu(&self, connection: Option<&str>) -> Option<Value> {
        let mut offered = match connection {
            Some("off") => action(true),
            Some("ready") => action(false),
            _ => return None,
        };
        let computers = self.peers.computers(&self.computer_name);
        if computers.len() > 1 && let Some(here) = computers.into_iter().find(|computer| computer.here) { offered["on"] = json!(here.name); }
        Some(offered)
    }
}

/// Where it's off, on the card: said by its row and its page.
pub(super) fn note_off(card: &mut Value, rows: &[fleet::ComputerConnection]) {
    let off: Vec<&str> = rows.iter().filter(|row| row.connection.off).map(|row| row.name.as_str()).collect();
    let of = rows.iter().filter(|row| !row.connection.removed).count();
    if let Some(words) = off_words(&off, of) { card["off"] = words; }
}

/// A server in one computer's own settings, turned off or on where it's kept.
pub(in crate::marketplace) fn switch_of_server(card: &mut Value) {
    let off = card["connection"] == "off";
    card["checklistActions"] = json!([action(off)]);
    if off { card["off"] = json!({ "words": "Off", "everywhere": true }); }
}

fn older(name: &str) -> (u16, Value) { no(409, &format!("{name} needs a newer version of Kuvo for this. It updates by itself.")) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_where_its_off_and_only_all_of_them_is_plain_off() {
        let words = |off: &[&str], of| off_words(off, of).map(|said| (str_at(&said, "words").to_owned(), said["everywhere"] == true));
        assert_eq!(words(&[], 3), None);
        assert_eq!(words(&["Studio"], 1), Some(("Off".into(), true)), "one computer: nothing to name");
        assert_eq!(words(&["hetzner"], 3), Some(("Off on hetzner".into(), false)));
        assert_eq!(words(&["mini", "hetzner"], 4), Some(("Off on 2 of 4 computers".into(), false)));
        assert_eq!(words(&["mini", "hetzner"], 2), Some(("Off".into(), true)));
    }
}
