//! Presentation of machine-local connection facts; no credential or OAuth data
//! crosses this boundary. Each integration's row says what's missing where (#5571):
//! a dot per computer, the button's words and the sheet's ticks, all decided here.
use super::*;
use fleet::{ComputerConnection, ConnectionState};

/// Past this many computers a row says its count in words instead of a dot each.
const MOST_DOTS: usize = 5;

/// How one computer's sign-in shows as a dot on the integration's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dot {
    SignedIn,
    NotYet,
    /// Its page is open in a browser now: not yet, and not offered again meanwhile.
    SigningIn,
    Refused,
    Away,
    /// It can't sign in now for a reason of its own (locked vault, an older Kuvo, still arriving).
    Problem,
    /// Removed from that computer only: nothing to sign in there.
    Removed,
    /// Turned off there: nothing to sign in either, whatever its sign-in is.
    Off,
    /// That computer hasn't said yet.
    Checking,
}

impl Dot {
    fn of(connection: &fleet::Connection) -> Self {
        if connection.removed {
            return Dot::Removed;
        }
        if connection.off {
            return Dot::Off;
        }
        match connection.state {
            ConnectionState::Connected => Dot::SignedIn,
            ConnectionState::NotSignedIn => Dot::NotYet,
            ConnectionState::SigningIn => Dot::SigningIn,
            ConnectionState::Refused => Dot::Refused,
            ConnectionState::Away => Dot::Away,
            ConnectionState::Checking => Dot::Checking,
            ConnectionState::Locked | ConnectionState::Unavailable | ConnectionState::WaitingForIntegration => Dot::Problem,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Dot::SignedIn => "signed-in",
            Dot::NotYet | Dot::SigningIn => "not-yet",
            Dot::Refused => "refused",
            Dot::Away | Dot::Removed | Dot::Off | Dot::Checking => "away",
            Dot::Problem => "problem",
        }
    }

    fn missing(self) -> bool {
        matches!(self, Dot::NotYet | Dot::Refused)
    }
}

/// One computer as an integration's row sees it.
pub(super) struct Seat<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub dot: Dot,
    /// The row's words for its state ("Vault locked").
    pub words: &'a str,
    /// A sign-in can be started for it from here.
    pub can_start: bool,
}

/// "a", "a and b", "a, b and c".
pub(super) fn names(list: &[&str]) -> String {
    match list {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What an integration asks of each computer: a browser sign-in, a pasted token, or a key in its Vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Auth {
    SignIn,
    Token,
    Key,
    /// Nothing: it's for everyone.
    Open,
}

/// The row's summary (`signedIn`), its status, and the sheet's words for picking computers
/// (`pick`), from the computers in their order (this computer first). A computer the integration
/// was removed from, or is off on, isn't counted: nothing's missing there.
pub(super) fn summary(all: &[Seat], auth: Auth) -> (Value, Value, Option<Value>) {
    let key = auth == Auth::Key;
    let seats: Vec<&Seat> = all.iter().filter(|seat| !matches!(seat.dot, Dot::Removed | Dot::Off)).collect();
    if seats.is_empty() && all.iter().any(|seat| seat.dot == Dot::Off) {
        return (json!({"count":0,"of":0,"words":"Off"}), json!({"words":"Off","tone":"quiet"}), None);
    }
    let of = seats.len();
    let count = seats.iter().filter(|seat| seat.dot == Dot::SignedIn).count();
    let words = match (key, of, count) {
        (true, 1, 1) => "Connected".to_owned(),
        (true, 1, _) => "Not connected".to_owned(),
        (true, _, count) if count == of => "Connected".to_owned(),
        (true, _, _) => format!("Connected on {count} of {of} computers"),
        (false, 1, 1) => "Signed in".to_owned(),
        (false, 1, _) => "Not signed in".to_owned(),
        (false, _, count) if count == of => "Signed in".to_owned(),
        _ => format!("Signed in on {count} of {of} computers"),
    };
    let missing: Vec<&Seat> = seats.iter().copied().filter(|seat| seat.dot.missing()).collect();
    let refused = !key && missing.iter().any(|seat| seat.dot == Dot::Refused);
    let mut signed = json!({"count":count,"of":of,"words":words});
    let tone = if count == of { "good" } else if refused { "warning" } else { "quiet" };
    let status = json!({"words":words,"tone":tone});
    if of > 1 && count < of {
        if of <= MOST_DOTS {
            signed["dots"] = json!(seats.iter().map(|seat| {
                let state = match seat.dot {
                    Dot::SignedIn if key => "Connected",
                    Dot::SignedIn => "Signed in",
                    Dot::NotYet if key => "Not connected yet",
                    Dot::NotYet => "Not signed in yet",
                    Dot::SigningIn if key => "Connecting…",
                    Dot::SigningIn => "Signing in",
                    Dot::Refused => "Refused",
                    Dot::Away => "Away",
                    Dot::Removed => "Removed there",
                    Dot::Off => "Off",
                    Dot::Checking => "Checking…",
                    Dot::Problem => seat.words,
                };
                json!({"computer":seat.key,"name":seat.name,"state":seat.dot.id(),"label":format!("{} · {state}", seat.name)})
            }).collect::<Vec<_>>());
        } else {
            signed["short"] = json!(format!("{count} of {of} computers"));
        }
    }
    if !missing.is_empty() {
        signed["missing"] = json!(missing.len());
    }
    // (The button offers only what can be started from here: not an older computer's, which
    // can't take a sign-in or a token from here yet. A key isn't signed in anywhere.)
    let offered: Vec<&Seat> = if key { Vec::new() } else { missing.iter().copied().filter(|seat| seat.can_start).collect() };
    let offered_refused = offered.iter().any(|seat| seat.dot == Dot::Refused);
    if !offered.is_empty() {
        let verb = if offered_refused { "Reconnect" } else { "Sign In" };
        let title = match offered.as_slice() {
            _ if of == 1 => verb.to_owned(),
            [one] => format!("{verb} on {}", one.name),
            several if offered_refused => format!("Reconnect {}", several.len()),
            several if count == 0 => format!("Sign In on {} Computers", several.len()),
            several => format!("Sign In on {} More", several.len()),
        };
        signed["action"] = json!({"id":"sign-in-all","title":title,"count":offered.len()});
    }
    if key || of < 2 || missing.is_empty() {
        return (signed, status, None);
    }
    let mut pick = json!({});
    if auth == Auth::Token && !offered.is_empty() {
        // (Pasted once here; this computer seals it to each one picked, over the vault's lane.)
        pick["line"] = json!("Paste the token once. It’s saved on each computer you pick, in that computer’s own vault.");
        pick["field"] = json!({"id":"token","title":"Personal access token","kind":"password"});
        pick["go"] = json!("Save on {count} Computers");
        pick["goOne"] = json!("Save on {name}");
        pick["saving"] = json!("Saving…");
        // (The sheet's words as it goes: the token checked with the service first, then saved.)
        pick["checking"] = json!("Checking the token…");
        pick["savingMany"] = json!("Saving on {count} Computers…");
        pick["savingOne"] = json!("Saving on {name}…");
    } else if !offered.is_empty() {
        pick["line"] = json!("Your browser opens here for each computer you pick, one at a time.");
        // (Reconnect where a sign-in was refused, as the row says it.)
        pick["go"] = json!(if offered_refused { "Reconnect {count} Computers" } else { "Sign In on {count} Computers" });
        pick["goOne"] = json!(if offered_refused { "Reconnect on {name}" } else { "Sign In on {name}" });
    }
    let away: Vec<&str> = seats.iter().filter(|seat| seat.dot == Dot::Away).map(|seat| seat.name).collect();
    if !away.is_empty() {
        let n = away.len();
        pick["later"] = json!(format!("{n} more when {} {} back", names(&away), if n == 1 { "is" } else { "are" }));
    }
    (signed, status, Some(pick))
}

/// Whether a row on the sheet can be ticked, and is ticked to start with: a computer still to
/// sign in, where it can be started from here, is; one signed in is ticked and can't be changed;
/// the others (away, can't sign in now) are neither.
fn tick(seat: &Seat) -> Value {
    let pickable = seat.dot.missing() && seat.can_start;
    json!({"ticked": seat.dot == Dot::SignedIn || pickable, "enabled": pickable})
}

impl MarketplaceService {
    /// `focus`: the sheet opened for one computer's sign-in (its row in the Vault, #5638): that
    /// row says so (`focus`), and nothing is picked or walked, so each row offers its own actions.
    pub(super) async fn checklist_card(&self, app: &InstalledApp, card: &mut Value, focus: Option<&str>, just: Option<&(String, fleet::Connection)>) {
        if app.auth == "open" { return; }
        let rows = self.connections_within(app, Some(super::PAGE_WAIT), just).await;
        let roster = self.peers.computers(&self.computer_name);
        let auth = if app.vault_header.is_some() { Auth::Key } else if app.auth == "token" { Auth::Token } else { Auth::SignIn };
        let mut sign_ins: Vec<Value> = rows.iter().map(|row| sign_in_row(row, roster.iter().find(|c| c.key == row.key), auth)).collect();
        if auth == Auth::Key {
            for (value,row) in sign_ins.iter_mut().zip(&rows) {
                value["actions"] = json!([]);
                if row.connection.removed {
                    value["words"] = json!("Removed from this computer");
                    if value["here"] == true {
                        // Focus the local row so the existing Add action is available
                        // even while the row is excluded from sign-in choices.
                        value["focus"] = json!(true);
                        value["actions"] = json!([{"id":"add","title":"Add on This Computer"}]);
                    }
                }
            }
        }
        self.offer_switches(&rows, &roster, &mut sign_ins);
        let seats: Vec<Seat> = rows.iter().zip(&sign_ins).map(|(row, value)| Seat {
            key: &row.key,
            name: &row.name,
            dot: Dot::of(&row.connection),
            words: value["words"].as_str().unwrap_or_default(),
            can_start: value["actions"].as_array().is_some_and(|actions| actions.iter().any(|action|
                matches!(action["id"].as_str(), Some("sign-in" | "try-again")) && action["enabled"] != false)),
        }).collect();
        let (mut signed, status, mut pick) = summary(&seats, auth);
        switch::note_off(card, &rows);
        if card["off"]["everywhere"] == false {
            // (The rows' own line: those that aren't counted are named.)
            let off = str_at(&card["off"], "words");
            signed["words"] = json!(format!("{}. {off}", str_at(&signed, "words")));
        }
        let focused = focus.and_then(|key| rows.iter().position(|row| row.key == key));
        if focused.is_some() { pick = None; }
        if pick.is_some() {
            let ticks: Vec<Value> = seats.iter().map(tick).collect();
            for (value, tick) in sign_ins.iter_mut().zip(ticks) { value["pick"] = tick; }
        }
        let focused = focused.map(|ix| sign_ins[ix]["focus"] = json!(true)).is_some();
        let offered = signed["action"]["count"].as_u64().unwrap_or(0);
        card["signIns"] = json!(sign_ins);
        card["signedIn"] = signed;
        card["status"] = status;
        if let Some(pick) = pick { card["pick"] = pick; }
        if offered > 0 && !focused {
            if let Some(actions) = card["checklistActions"].as_array_mut() {
                let title = if offered == 1 { "Sign In on 1 Computer".into() } else { format!("Sign In on All {offered}") };
                actions.push(json!({"id":"sign-in-all","title":title,"count":offered}));
            }
        }
    }

    pub(super) async fn checklist_sign_in(&self, app: &InstalledApp, body: &Value) -> (u16, Value) {
        let computer = str_at(body, "computer");
        if app.auth != "token" { return self.sign_in_on(app, computer).await; }
        let token = str_at(body, "token");
        // (Checked with the service before it's kept anywhere, as a pasted one is.)
        if let Err(e) = self.connections.check_token(app, token).await { return no(e.status, &e.message); }
        match self.token_on(app, computer, token).await {
            Ok(()) => (200, json!({"connection":self.connections.connection_state(app).await,"problems":self.connections.project_apps(None).await})),
            Err((status, message)) => no(status, &message),
        }
    }

    /// A token pasted once, saved on each computer picked (#5571): checked with the service first
    /// (`check: true` only checks it), then kept here in this vault, and elsewhere sealed to that
    /// computer over the vault's encrypted lane, where it's checked again before it's kept. Each
    /// computer's outcome, in words. A token the service refuses, or that can't be checked, is
    /// kept nowhere.
    pub(super) async fn save_token(&self, app: &InstalledApp, body: &Value) -> (u16, Value) {
        if app.auth != "token" { return no(400, "This integration doesn’t take a token."); }
        let token = str_at(body, "token");
        if !token_shape(token) { return no(400, "Enter the personal access token issued by the service."); }
        if let Err(e) = self.connections.check_token(app, token).await { return no(e.status, &e.message); }
        if body["check"] == true { return (200, json!({"checked": true})); }
        let mut picked: Vec<&str> = Vec::new();
        for key in body["computers"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !picked.contains(&key) { picked.push(key); }
        }
        if picked.is_empty() { return no(400, "Choose the computers to save it on."); }
        let roster = self.peers.computers(&self.computer_name);
        let outcomes = futures_util::future::join_all(picked.iter().map(|key| self.token_on(app, key, token))).await;
        let computers: Vec<Value> = picked.iter().zip(outcomes).map(|(key, outcome)| {
            let name = roster.iter().find(|c| c.key == *key).map_or(*key, |c| c.name.as_str());
            match outcome {
                Ok(()) => json!({"computer":key,"name":name,"state":"signed-in","words":"Signed in"}),
                // (Try Again sends the token still in the sheet's field; once it's gone, the row
                // asks for it again in `pasteAgain`.)
                Err((_, message)) => json!({"computer":key,"name":name,"state":"failed","words":"Not saved","line":message,
                    "actions":[{"id":"try-again","title":"Try Again"}],"pasteAgain":"Paste the token again to retry"}),
            }
        }).collect();
        (200, json!({"computers": computers}))
    }

    /// The token kept on one computer: here, or sent to it. Why not, in plain words.
    async fn token_on(&self, app: &InstalledApp, computer: &str, token: &str) -> Result<(), (u16, String)> {
        let Some(c) = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == computer) else {
            return Err((404, "That computer is no longer in your setup.".into()));
        };
        if c.here {
            return self.connections.connect_token(app, token).await.map_err(|e| (e.status, e.message));
        }
        if !token_shape(token) { return Err((400, "Enter the personal access token issued by the service.".into())); }
        if !c.present && !c.standby { return Err((503, format!("{} is away. It can be saved there when it’s back.", c.name))); }
        if !c.supports_token_copy { return Err((409, format!("{} takes a token from here once Kuvo updates.", c.name))); }
        let (status, _) = self.peers.send_token(&c.key, &app.id, &crate::marketplace::connections::credentials_name(app), token).await;
        // (The other computer's own reason, in words naming it: its answer is written as "this
        // computer", which here would read as the computer the user is at.)
        Err((status, match status {
            200 => return Ok(()),
            423 => format!("{}’s vault is locked, so it can’t keep the token yet.", c.name),
            // (Its own check: a network or address rule there may differ from here.)
            422 => format!("{} refused this token on {}.", app.title, c.name),
            502 => format!("{} couldn’t reach {} to check the token.", c.name, app.title),
            409 => format!("The integration hasn’t reached {} yet.", c.name),
            400 => format!("{} refused the token. Check it and paste it again.", c.name),
            501 => format!("{} takes a token from here once Kuvo updates.", c.name),
            503 | 504 => format!("{} didn’t answer.", c.name),
            _ => format!("{} couldn’t keep the token.", c.name),
        }))
    }

    /// A token another computer sent for one of these integrations: checked with the service from
    /// here, then kept in this computer's own vault, as one entered here would be, if it's still
    /// that integration (`name` is its credential's) and takes a token.
    pub(in crate::marketplace) async fn receive_token(&self, id: &str, name: &str, token: &str) -> (u16, String) {
        let app = match self.require_app(id) {
            Ok(app) if app.auth == "token" && crate::marketplace::connections::credentials_name(&app) == name => app,
            _ => return (409, "The integration is waiting to reach this computer.".into()),
        };
        if let Err(e) = self.connections.check_token(&app, token).await { return (e.status, e.message); }
        match self.connections.connect_token(&app, token).await {
            Ok(()) => (200, String::new()),
            Err(e) => (e.status, e.message),
        }
    }
}

/// What a personal access token looks like (as `connect_token` checks it): refused before it's sent.
fn token_shape(token: &str) -> bool {
    (4..=8192).contains(&token.len()) && token.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub(super) fn sign_in_row(row: &ComputerConnection, computer: Option<&MarketplaceComputer>, auth: Auth) -> Value {
    let here = computer.is_some_and(|c| c.here);
    if row.connection.off {
        // (Off is all it is till it's on again. What's to be done then is said beside it.)
        let mut value = json!({"computer":row.key,"name":row.name,"here":here,"state":"off","words":"Off","actions":[]});
        if auth != Auth::Key && matches!(row.connection.state, ConnectionState::NotSignedIn | ConnectionState::Refused) {
            value["line"] = json!("You sign in again once it’s on.");
        } else if row.connection.state == ConnectionState::Connected && let Some(at) = row.connection.signed_in_at {
            value["at"] = json!(at);
        }
        return value;
    }
    let key = auth == Auth::Key;
    let token = auth == Auth::Token;
    let (state, words, mut line, mut actions) = if auth == Auth::Open {
        match row.connection.state {
            ConnectionState::Connected => ("signed-in", "On", None, vec![]),
            ConnectionState::NotSignedIn => ("not-signed-in", "Removed", None, vec![]),
            ConnectionState::Away => ("away", "Away", None, vec![]),
            ConnectionState::Checking => ("checking", "Checking…", None, vec![]),
            ConnectionState::WaitingForIntegration => ("waiting-for-integration", "Waiting for integration", Some("The integration hasn’t reached it yet."), vec![]),
            _ => ("cant-keep", "Can’t tell yet", Some("It can say once Kuvo updates there by itself."), vec![]),
        }
    } else if key {
        match row.connection.state {
            ConnectionState::Connected => ("signed-in", "Connected", None, vec![]),
            ConnectionState::NotSignedIn => ("not-signed-in", "Not connected", None, vec![]),
            ConnectionState::SigningIn => ("signing-in", "Connecting…", None, vec![]),
            ConnectionState::Refused => ("refused", "Key refused", Some("The service refused this key."), vec![]),
            ConnectionState::Away => ("away", "Away", None, vec![]),
            ConnectionState::Checking => ("checking", "Checking…", None, vec![]),
            ConnectionState::Locked => ("vault-locked", "Vault locked", Some(if here { "Unlock the vault on this computer first." } else { "Its vault is locked, so it can’t keep the key yet." }), vec![]),
            ConnectionState::Unavailable if row.connection.problem.is_some() => ("waiting-for-key", "Waiting for the key", Some(if here { "The current key isn’t in this computer’s Vault yet." } else { "The current key isn’t in its Vault yet." }), vec![]),
            ConnectionState::Unavailable => ("cant-keep", "Can’t connect yet", Some(if here { "It can use the key once Kuvo updates by itself." } else { "It can use the key once Kuvo updates." }), vec![]),
            ConnectionState::WaitingForIntegration => ("waiting-for-integration", "Waiting for integration", Some(if here { "The integration hasn’t reached this computer yet." } else { "The integration hasn’t reached it yet." }), vec![]),
        }
    } else {
        match row.connection.state {
            ConnectionState::Connected => ("signed-in", "Signed in", None, vec![json!({"id":"sign-out","title":"Sign Out"}),json!({"id":"sign-in-again","title":"Sign In Again"})]),
            ConnectionState::NotSignedIn => ("not-signed-in", "Not signed in", None, vec![json!({"id":"sign-in","title":"Sign In"})]),
            ConnectionState::SigningIn => ("signing-in", "Waiting for you in the browser", None, vec![]),
            ConnectionState::Refused => ("refused", "Sign-in refused", Some("The service refused the sign-in."), vec![json!({"id":"try-again","title":"Try Again"})]),
            ConnectionState::Away => ("away", "Away", None, vec![]),
            ConnectionState::Checking => ("checking", "Checking…", None, vec![]),
            // (Another computer's row names nothing to do there: a server or sandbox has no app.)
            ConnectionState::Locked => ("vault-locked", "Vault locked", Some(if here { "Unlock the vault on this computer first." } else { "Its vault is locked, so it can’t keep sign-ins yet." }), vec![]),
            ConnectionState::Unavailable => ("cant-keep", "Can’t keep sign-ins yet", Some("It can keep sign-ins once Kuvo updates by itself."), vec![]),
            ConnectionState::WaitingForIntegration => ("waiting-for-integration", "Waiting for integration", Some(if here { "The integration hasn’t reached this computer yet." } else { "The integration hasn’t reached it yet." }), vec![]),
        }
    };
    if token {
        // (The token is entered here for any computer; another one's is sealed to it.)
        for action in &mut actions {
            if action["id"] == "sign-out" { continue; }
            action["form"] = json!({"title":"Sign In","submit":"Sign In","fields":[{"id":"token","title":"Personal access token","kind":"password"}]});
        }
    }
    let older = if token { computer.is_some_and(|c| !c.supports_token_copy) } else if key { false } else { computer.is_some_and(|c| !c.supports_remote_sign_in) };
    if !key && !here && older {
        for action in &mut actions { action["enabled"] = json!(false); }
        if !actions.is_empty() { line = Some("It can be signed in from here once Kuvo updates."); }
    }
    let mut value = json!({"computer":row.key,"name":row.name,"here":here,"state":state,"words":words,"actions":actions});
    if row.connection.removed { value["removedHere"] = json!(true); }
    if let Some(at) = row.connection.signed_in_at { value["at"] = json!(at); }
    let line = if key { line } else { row.connection.problem.as_deref().or(line) };
    if let Some(line) = line { value["line"] = json!(line); }
    value
}

/// Whether any computer's row is still settling: a status check is under way, or the integration
/// or its key hasn't reached that computer yet. The page reads itself again for it.
pub(super) fn settling(card: &Value) -> bool {
    card["signIns"].as_array().is_some_and(|rows| rows.iter().any(|row| matches!(row["state"].as_str(), Some("checking" | "waiting-for-integration" | "waiting-for-key"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seats<'a>(list: &'a [(&'a str, Dot)]) -> Vec<Seat<'a>> {
        list.iter().map(|(name, dot)| Seat { key: name, name, dot: *dot, words: "Vault locked", can_start: true }).collect()
    }

    #[test]
    fn a_row_names_the_one_computer_missing_and_dots_each_in_order() {
        let list = [("This Mac", Dot::SignedIn), ("mini", Dot::SignedIn), ("lokum", Dot::Away), ("hetzner", Dot::NotYet)];
        let (signed, status, pick) = summary(&seats(&list), Auth::SignIn);
        assert_eq!(signed["words"], "Signed in on 2 of 4 computers");
        assert_eq!(status["tone"], "quiet");
        assert_eq!(signed["action"]["title"], "Sign In on hetzner");
        let dots: Vec<(&str, &str)> = signed["dots"].as_array().unwrap().iter().map(|dot| (dot["state"].as_str().unwrap(), dot["label"].as_str().unwrap())).collect();
        assert_eq!(dots, [("signed-in", "This Mac · Signed in"), ("signed-in", "mini · Signed in"), ("away", "lokum · Away"), ("not-yet", "hetzner · Not signed in yet")]);
        let pick = pick.unwrap();
        assert_eq!(pick["later"], "1 more when lokum is back");
        assert_eq!(pick["go"], "Sign In on {count} Computers");
    }

    #[test]
    fn several_missing_say_how_many_more_and_a_refusal_says_reconnect() {
        let more = [("This Mac", Dot::SignedIn), ("mini", Dot::NotYet), ("lokum", Dot::NotYet), ("hetzner", Dot::NotYet)];
        assert_eq!(summary(&seats(&more), Auth::SignIn).0["action"]["title"], "Sign In on 3 More");
        let none = [("This Mac", Dot::NotYet), ("mini", Dot::NotYet)];
        assert_eq!(summary(&seats(&none), Auth::SignIn).0["action"]["title"], "Sign In on 2 Computers");
        let one_refused = [("This Mac", Dot::SignedIn), ("hetzner", Dot::Refused)];
        let (signed, status, pick) = summary(&seats(&one_refused), Auth::SignIn);
        let pick = pick.unwrap();
        assert_eq!((pick["goOne"].as_str(), pick["go"].as_str()), (Some("Reconnect on {name}"), Some("Reconnect {count} Computers")), "the sheet says it as the row does");
        assert_eq!(signed["action"]["title"], "Reconnect on hetzner");
        assert_eq!(signed["dots"][1]["label"], "hetzner · Refused");
        assert_eq!(status["tone"], "warning");
        let some_refused = [("This Mac", Dot::SignedIn), ("mini", Dot::NotYet), ("hetzner", Dot::Refused)];
        assert_eq!(summary(&seats(&some_refused), Auth::SignIn).0["action"]["title"], "Reconnect 2");
    }

    #[test]
    fn a_row_signed_in_everywhere_says_signed_in_with_no_dots_or_button() {
        let all = [("This Mac", Dot::SignedIn), ("mini", Dot::SignedIn)];
        let (signed, status, pick) = summary(&seats(&all), Auth::SignIn);
        assert_eq!(signed["words"], "Signed in");
        assert_eq!(status["words"], "Signed in");
        assert!(signed.get("dots").is_none() && signed.get("action").is_none() && pick.is_none());
    }

    #[test]
    fn one_computer_has_no_dots_and_past_five_the_count_is_in_words() {
        let alone = [("This Mac", Dot::NotYet)];
        let (signed, _, pick) = summary(&seats(&alone), Auth::SignIn);
        assert_eq!(signed["words"], "Not signed in");
        assert_eq!(signed["action"]["title"], "Sign In");
        assert!(signed.get("dots").is_none() && pick.is_none());
        let eight: Vec<(&str, Dot)> = ["a", "b", "c", "d", "e", "f", "g", "h"].iter().enumerate().map(|(ix, name)| (*name, if ix == 0 { Dot::SignedIn } else { Dot::NotYet })).collect();
        let (signed, _, _) = summary(&seats(&eight), Auth::SignIn);
        assert!(signed.get("dots").is_none());
        assert_eq!(signed["short"], "1 of 8 computers");
        assert_eq!(signed["action"]["title"], "Sign In on 7 More");
    }

    #[test]
    fn a_token_is_pasted_once_and_saved_on_the_computers_picked_like_a_sign_in() {
        let list = [("This Mac", Dot::SignedIn), ("mini", Dot::NotYet), ("lokum", Dot::Away), ("hetzner", Dot::NotYet)];
        let (signed, _, pick) = summary(&seats(&list), Auth::Token);
        assert_eq!(signed["action"]["title"], "Sign In on 2 More", "as an OAuth row says it");
        let pick = pick.unwrap();
        assert_eq!(pick["line"], "Paste the token once. It’s saved on each computer you pick, in that computer’s own vault.");
        assert_eq!((pick["go"].as_str(), pick["goOne"].as_str(), pick["saving"].as_str()), (Some("Save on {count} Computers"), Some("Save on {name}"), Some("Saving…")));
        assert_eq!(pick["field"]["kind"], "password");
        assert_eq!((pick["checking"].as_str(), pick["savingMany"].as_str(), pick["savingOne"].as_str()), (Some("Checking the token…"), Some("Saving on {count} Computers…"), Some("Saving on {name}…")));
        assert_eq!(pick["later"], "1 more when lokum is back");
        let words = serde_json::to_string(&pick).unwrap();
        assert!(!words.contains("Kuvo there") && !words.contains("on that computer"), "nothing to do on a computer with no app: {words}");
    }

    #[test]
    fn the_button_offers_only_what_can_be_started_here_and_a_removed_computer_isnt_counted() {
        let three = [("This Mac", Dot::SignedIn), ("old", Dot::NotYet), ("busy", Dot::SigningIn)];
        let mut list = seats(&three);
        list[1].can_start = false;
        list[2].can_start = false;
        let (signed, _, pick) = summary(&list, Auth::SignIn);
        assert!(signed.get("action").is_none(), "an older computer and one mid-sign-in: nothing to start");
        assert_eq!(signed["missing"], 1, "mid-sign-in isn't counted as missing");
        assert!(pick.unwrap().get("go").is_none());
        let removed = [("This Mac", Dot::SignedIn), ("mini", Dot::SignedIn), ("hetzner", Dot::Removed)];
        let (signed, _, _) = summary(&seats(&removed), Auth::SignIn);
        assert_eq!((signed["words"].as_str(), signed["of"].as_u64()), (Some("Signed in"), Some(2)));
        assert!(signed.get("dots").is_none());
    }

    #[test]
    fn the_sheet_ticks_whats_missing_and_greys_what_isnt_up_to_you() {
        let list = [("This Mac", Dot::SignedIn), ("mini", Dot::NotYet), ("lokum", Dot::Away), ("hetzner", Dot::Problem)];
        let ticks: Vec<Value> = seats(&list).iter().map(tick).collect();
        assert_eq!(ticks, [json!({"ticked":true,"enabled":false}), json!({"ticked":true,"enabled":true}), json!({"ticked":false,"enabled":false}), json!({"ticked":false,"enabled":false})]);
    }

    #[test]
    fn a_key_integration_counts_connected_computers_without_sign_in_words_or_actions() {
        let list = [("This Mac", Dot::SignedIn), ("mini", Dot::Problem), ("lokum", Dot::Away)];
        let mut list_seats = seats(&list);
        list_seats[1].words = "Waiting for integration";
        let (signed, status, pick) = summary(&list_seats, Auth::Key);
        assert_eq!((signed["count"].as_u64(), signed["of"].as_u64()), (Some(1), Some(3)));
        assert_eq!(signed["words"], "Connected on 1 of 3 computers");
        assert_eq!(status["words"], "Connected on 1 of 3 computers");
        assert!(signed.get("action").is_none() && signed.get("missing").is_none() && pick.is_none());
        let labels: Vec<&str> = signed["dots"].as_array().unwrap().iter().map(|dot| dot["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["This Mac · Connected", "mini · Waiting for integration", "lokum · Away"]);
        let words = format!("{} {} {}", signed["words"].as_str().unwrap(), status["words"].as_str().unwrap(), labels.join(" ")).to_lowercase();
        assert!(!words.contains("sign") && !words.contains("browser"), "{words}");
        let all = [("This Mac", Dot::SignedIn), ("mini", Dot::SignedIn)];
        let (signed, _, pick) = summary(&seats(&all), Auth::Key);
        assert_eq!(signed["words"], "Connected");
        assert!(signed.get("dots").is_none() && signed.get("action").is_none() && pick.is_none());
        let alone = [("This Mac", Dot::Problem)];
        let (signed, _, _) = summary(&seats(&alone), Auth::Key);
        assert_eq!(signed["words"], "Not connected");
        assert!(signed.get("action").is_none());
    }
}
