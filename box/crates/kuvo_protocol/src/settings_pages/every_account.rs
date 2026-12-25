//! Accounts across all of a person's computers: each account once, under its agent, with the
//! computers it's on where that isn't all of them. Made from what each computer tells of its
//! own accounts (the rows of `kuvo/accounts/catalog?layout=rows`).

use serde_json::{Value, json};

use super::accounts::{account_main_name, account_row, plan_chip, sign_in, versioned};
use super::everywhere::{self, NotTold, Telling};
use super::in_words;
use crate::display_words::listed;

pub const SECTION: &str = "every-account";
const TITLE: &str = "Accounts";
const ORDER: [&str; 5] = ["claude", "codex", "antigravity", "cursor", "opencode"];

/// How a computer stands, for what it tells of its accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing<'a> {
    Answers,
    /// It's reading them, or hasn't been heard yet: what's here is how they were before.
    Checking,
    /// It doesn't answer; when what's here was so ("at 14:05"), where that's known.
    Away(Option<&'a str>),
    /// Its Kuvo is from before accounts were told.
    Older,
}

/// One computer and its accounts, this one first.
#[derive(Clone, Debug)]
pub struct Computer<'a> {
    pub id: &'a str,
    /// As a title says it: "This Mac", "devbox".
    pub name: &'a str,
    pub here: bool,
    /// A rented one: an account missing there isn't said.
    pub rental: bool,
    pub standing: Standing<'a>,
    /// None: never told.
    pub rows: Option<&'a [Value]>,
    pub apart: &'a [Value],
    /// Why some couldn't be read there (OpenCode's providers), in words.
    pub unread: Option<&'a str>,
    /// Its coding agents don't run, so not all their accounts are known.
    pub down: bool,
}

impl Computer<'_> {
    fn answers(&self) -> bool {
        self.standing == Standing::Answers
    }

    /// Whether an account it doesn't show isn't there, of a coding agent's or an OpenCode
    /// provider's. (One being asked may have it by now.)
    fn knows(&self, provider: bool) -> bool {
        self.rows.is_some() && self.standing != Standing::Checking && if provider { self.unread.is_none() } else { !self.down }
    }

    /// Why nothing can be done there now, shortly.
    fn why_not(&self) -> Option<&'static str> {
        match self.standing {
            Standing::Answers if self.rows.is_some() => None,
            Standing::Answers | Standing::Checking => Some("Checking…"),
            Standing::Away(_) => Some("Not answering"),
            Standing::Older => Some("Updates first"),
        }
    }

    fn own<'b>(&'b self, service: &str) -> Option<&'b Value> {
        self.rows?.iter().find(|entry| program(entry) && entry["service"] == service)
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// A coding agent's own row, which its program is told on too.
fn program(entry: &Value) -> bool {
    entry["side"] != "engine" && entry["added"] != true
}

fn installed(entry: &Value) -> bool {
    entry["section"] != "addCodingAgent" && entry["state"] != "notInstalled"
}

fn broken(entry: &Value) -> bool {
    matches!(text(entry, "state"), "ended" | "problem") || (entry["added"] == true && entry["state"] == "signedOut")
}

pub(super) fn rank(service: &str) -> usize {
    ORDER.iter().position(|known| *known == service).unwrap_or(ORDER.len())
}

/// How OpenCode is signed in to a provider, read from the line its computer says it with (a
/// computer on an older Kuvo says some of them another way).
#[derive(Debug, PartialEq, Eq)]
struct WayIn<'a> {
    key: bool,
    /// The name it was given, or who it is; empty where there's none.
    name: &'a str,
    /// How many are saved there.
    count: usize,
}

/// A name OpenCode gives a sign-in by itself ("OAuth", "API key 2"): it says nothing of whose it is.
fn unnamed(name: &str) -> bool {
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
    name.eq_ignore_ascii_case("oauth") || name.eq_ignore_ascii_case("api key")
}

fn way_in(line: &str) -> WayIn<'_> {
    let counted = line.rsplit_once(" · ").and_then(|(first, last)| {
        let (count, what) = last.split_once(' ')?;
        let count = count.parse::<usize>().ok()?;
        // (OpenCode Go keeps one key several times: its entries aren't keys to count.)
        matches!(what, "accounts" | "keys" | "saved key entries" | "connections").then(|| (first, if matches!(what, "accounts" | "keys") { count } else { 1 }))
    });
    let (first, count) = counted.unwrap_or((line, 1));
    let key = first == "API key" || first.starts_with("API key · ") || first.starts_with("From ");
    let name = ["API key · ", "Signed in as ", "Signed in with "].iter().find_map(|before| first.strip_prefix(before)).unwrap_or(first);
    WayIn { key, name: if name == "Signed in" || unnamed(name) { "" } else { name }, count }
}

/// An account as one computer has it.
struct Found<'a> {
    at: usize,
    entry: &'a Value,
    /// As that computer's own Accounts draws it.
    row: Value,
    /// Who it's signed in as; none where that isn't known, so it's never taken for another's.
    who: Option<String>,
    key: bool,
    plan: Option<&'a str>,
    /// How many keys or sign-ins of it are saved there.
    count: usize,
}

impl<'a> Found<'a> {
    fn new(at: usize, here: bool, entry: &'a Value) -> Self {
        let mut row = sign_in(entry, here);
        let meta = &entry["metadata"];
        let plan = meta["plan"].as_str().map(str::trim).filter(|plan| !plan.is_empty());
        let mut count = 1;
        let who = if entry["side"] == "engine" {
            // (A provider's account is the provider with its key's name, or who it's signed in as.)
            (entry["state"] == "signedIn").then(|| {
                let way = way_in(text(entry, "line"));
                count = way.count;
                row["value"]["glyph"] = if way.key { "key" } else { "person" }.into();
                row["value"]["name"] = way.name.into();
                row["line"] = "".into();
                format!("{} {}", text(&row, "title"), way.name)
            })
        } else {
            let name = match entry["state"] == "signedIn" {
                true => text(&row, "title").to_owned(),
                false => account_main_name(meta["accountShortName"].as_str().filter(|short| *short != text(entry, "name")), plan, "", meta["accountLabel"].as_str()),
            };
            let known = !name.is_empty() && name != "Default account";
            if known && broken(entry) {
                // (Signed out, it's called what it was.)
                row["title"] = name.as_str().into();
                if let Some(chip) = plan_chip(plan) {
                    row["value"]["chip"] = chip.into();
                }
            }
            if !known && entry["state"] == "signedIn" {
                // (Nobody's name was read: it's called by its plan, or that it's a key.)
                let chip = row["value"].as_object_mut().and_then(|value| value.remove("chip"));
                row["title"] = chip.unwrap_or_default();
            }
            known.then(|| name.split(" · ").find(|part| part.contains('@')).unwrap_or(&name).to_owned())
        };
        let key = row["value"]["glyph"] == "key";
        Self { at, entry, row, who: who.map(|who| who.trim().to_lowercase()), key, plan, count }
    }

    fn label(&self) -> &str {
        text(&self.entry["metadata"], "accountLabel")
    }

    fn action(&self, id: &str) -> Option<&'a Value> {
        self.entry["actions"].as_array()?.iter().find(|action| action["id"] == id)
    }

    /// What signs this account out where it is. An agent only its own program signs out is taken
    /// out of Kuvo instead (`leaves`).
    fn sign_out(&self) -> Option<&'a Value> {
        self.action("signOut").or_else(|| self.action("disconnect")).or_else(|| self.action("remove"))
    }

    fn leaves(&self) -> bool {
        self.entry["added"] != true && self.sign_out().is_some_and(|action| action["id"] == "remove")
    }
}

/// One account, on each computer that has it.
struct Account<'a> {
    on: Vec<Found<'a>>,
}

impl<'a> Account<'a> {
    fn plan(&self) -> Option<&'a str> {
        self.on.iter().find_map(|found| found.plan)
    }

    /// What's said beside a provider's name: the key, or whose sign-in it is. How many only where
    /// that's so on every computer that has it.
    fn way_in(&self) -> Option<String> {
        let first = self.on.iter().find(|found| found.row["value"]["name"].is_string())?;
        let name = text(&first.row["value"], "name");
        let count = first.count;
        let count = if self.on.iter().all(|found| found.count == count) { count } else { 1 };
        let words = match (first.key, count) {
            // (From the environment, it's called by its variable.)
            (true, 1) if name.starts_with("From ") => name.to_owned(),
            (true, 1) => ["API key", name].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" · "),
            (true, count) => [format!("{count} API keys").as_str(), name].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" · "),
            (false, 1) => name.to_owned(),
            (false, count) if name.is_empty() => format!("{count} accounts"),
            (false, count) => format!("{name} and {} more", count - 1),
        };
        (!words.is_empty()).then_some(words)
    }

    fn is(&self, found: &Found) -> bool {
        let first = &self.on[0];
        first.who.is_some()
            && first.who == found.who
            && first.key == found.key
            && !self.on.iter().any(|other| other.at == found.at)
            && match (self.plan(), found.plan) {
                (Some(ours), Some(theirs)) => ours == theirs,
                _ => true,
            }
    }
}

/// The same account on several computers is one. Two of one computer never are, nor one whose
/// name isn't known; and one whose plan isn't known isn't guessed between two it could be.
fn merged(found: Vec<Found>) -> Vec<Account> {
    let mut accounts: Vec<Account> = Vec::new();
    let (planned, unknown): (Vec<_>, Vec<_>) = found.into_iter().partition(|found| found.plan.is_some());
    for found in planned.into_iter().chain(unknown) {
        let same: Vec<usize> = (0..accounts.len()).filter(|index| accounts[*index].is(&found)).collect();
        let named = same.iter().copied().filter(|index| accounts[*index].on.iter().any(|other| other.label() == found.label())).collect::<Vec<_>>();
        match (named.as_slice(), same.as_slice()) {
            ([one], _) | ([], [one]) => accounts[*one].on.push(found),
            _ => accounts.push(Account { on: vec![found] }),
        }
    }
    for account in &mut accounts {
        account.on.sort_by_key(|found| found.at);
    }
    accounts
}

/// Computers' names in a row's margin, where there's room for two.
fn few(names: &[&str]) -> String {
    match names {
        [first, _, _, ..] => format!("{first} and {} more", names.len() - 1),
        _ => listed(names),
    }
}

/// Where an account is, said only where one of the computers doesn't have it, and always where it
/// is, never where it isn't: in a row's margin, and in full where that only counts them.
struct Where {
    words: String,
    all: Option<String>,
}

fn whereabouts(account: &Account, computers: &[Computer]) -> Option<Where> {
    let provider = account.on[0].entry["side"] == "engine";
    let has = |at: usize| account.on.iter().any(|found| found.at == at);
    if computers.len() < 2 {
        return None;
    }
    let well: Vec<&str> = account.on.iter().filter(|found| !broken(found.entry)).map(|found| computers[found.at].name).collect();
    // (Whose it is isn't known: it may be on the others too, under a row of its own.)
    let missing = account.on[0].who.is_none() || computers.iter().enumerate().any(|(at, computer)| computer.knows(provider) && !computer.rental && !has(at));
    let on = match (well.as_slice(), account.on.as_slice()) {
        // (Its one computer is named here, and what's wrong there needn't say it again.)
        ([], [only]) => vec![computers[only.at].name],
        _ => well,
    };
    (missing && !on.is_empty()).then(|| match on.as_slice() {
        [_] | [_, _] => Where { words: on.join(", "), all: None },
        _ => Where { words: format!("{} computers", on.len()), all: Some(on.join(", ")) },
    })
}

/// The sheet that signs in on `computer`, or what keeps it from opening there.
enum Way {
    Sheet(Value),
    /// The agent isn't there yet: Kuvo installs it first.
    Installs,
    Not(&'static str),
}

/// How to sign in to `service` on a computer; `provider`: to that provider of OpenCode's (its id
/// and name), instead of choosing one.
fn way(computer: &Computer, service: &str, provider: Option<(&str, &str)>) -> Way {
    if let Some(why) = computer.why_not() {
        return Way::Not(why);
    }
    let Some(own) = computer.own(service) else { return Way::Not("Not available there") };
    if own["actions"].as_array().is_none_or(Vec::is_empty) {
        return Way::Not("Not available now");
    }
    if !installed(own) || own["actions"].as_array().into_iter().flatten().any(|action| action["id"] == "install") {
        return Way::Installs;
    }
    let sheet = |kind: &str, account: &str, side: &str, name: &str| {
        let mut sheet = json!({ "kind": kind, "account": account, "side": side, "name": name, "label": name, "mark": service });
        if computer.here {
            sheet["sheetTitle"] = format!("Sign In to {name}").into();
        } else {
            sheet["sheetTitle"] = format!("Sign In to {name} on {}", computer.name).into();
            sheet["computer"] = computer.id.into();
        }
        sheet
    };
    if let Some((id, name)) = provider {
        return Way::Sheet(sheet("signIn", id, "engine", name));
    }
    let offered = |id: &str| {
        computer.rows.into_iter().flatten()
            .filter(|entry| entry["side"] != "engine" && entry["service"] == service)
            .find_map(|entry| {
                let action = entry["actions"].as_array()?.iter().find(|action| action["id"] == id)?;
                Some((entry, action["here"] == true && !computer.here))
            })
    };
    let first = if own["state"] == "signedOut" || service == "opencode" { ["signIn", "addAnother"] } else { ["addAnother", "signIn"] };
    let found = first.into_iter().find_map(|id| offered(id).map(|(entry, only_there)| (id, entry, only_there)));
    match found {
        Some((_, _, true)) => Way::Not("Only on that computer"),
        Some((id, entry, false)) => Way::Sheet(sheet(if id == "addAnother" { "addAccount" } else { "signIn" }, text(entry, "id"), "agents", text(own, "name"))),
        None => Way::Not("One account only"),
    }
}

/// What a row's button or menu does about signing in on a computer.
fn sign_in_action(id: String, title: &str, way: Way, note: Option<String>) -> Value {
    let mut action = json!({ "id": id, "title": title, "placement": "menu", "style": "default", "busyWords": "Signing in…" });
    match way {
        Way::Sheet(mut sheet) => {
            if let Some(note) = note {
                sheet["note"] = note.into();
            }
            action["accountAction"] = sheet;
        }
        Way::Installs => action["busyWords"] = "Installing…".into(),
        Way::Not(why) => {
            action["can"] = json!({ "why": why });
            action["detail"] = why.into();
        }
    }
    action
}

/// A sentence's end, once.
fn sentence(words: &str) -> String {
    let words = words.trim();
    if words.ends_with(['.', '!', '?', '…']) { words.to_owned() } else { format!("{words}.") }
}

fn on(computer: &Computer, alone: bool) -> String {
    if alone { String::new() } else { format!(" on {}", in_words(computer.name)) }
}

/// What's wrong with an account on one computer, and the button that puts it right there, whose
/// sheet says who signs in.
fn trouble(found: &Found, computer: &Computer, alone: bool, placed: bool, sign_in_as: Option<&str>, actions: &mut Vec<Value>) -> Value {
    // (`placed`: its row names that computer already.)
    let nowhere_else = alone || placed;
    let place = on(computer, nowhere_else);
    let mut said = if found.entry["state"] == "problem" {
        let line = text(&found.row, "line");
        json!({ "words": format!("Something’s wrong{place}."), "detail": sentence(if line.is_empty() { "Sign in again" } else { line }) })
    } else {
        let what = if text(found.entry, "line") == "Subscription ended" { "Subscription ended" } else { "Signed out" };
        json!({ "words": format!("{what}{place}."), "detail": if nowhere_else { "Agents can’t use it." } else { "Agents there can’t use it." } })
    };
    let again = found.action("signInAgain").or_else(|| found.action("signIn")).filter(|action| computer.here || action["here"] != true);
    if again.is_some() && computer.answers() {
        let entry = found.entry;
        let side = entry["side"].as_str().unwrap_or("agents");
        let name = match side { "engine" => text(&found.row, "title"), _ => text(entry, "name") };
        let mut sheet = json!({ "kind": "signIn", "account": entry["id"], "side": side, "name": name, "mark": entry["service"].as_str().unwrap_or("opencode"),
            "label": entry["metadata"]["accountLabel"].as_str().unwrap_or(name),
            "sheetTitle": format!("Sign In to {name}{}", if computer.here { String::new() } else { on(computer, alone) }) });
        if !computer.here {
            sheet["computer"] = computer.id.into();
        }
        if let Some(note) = sign_in_as {
            sheet["note"] = note.into();
        }
        let id = format!("again@{}", computer.id);
        actions.push(json!({ "id": id, "title": "Sign In…", "placement": "button", "style": "default", "busyWords": "Signing in…", "accountAction": sheet }));
        said["action"] = id.into();
    } else if let Some(why) = computer.why_not() {
        said["why"] = why.into();
    }
    said
}

/// Signing it out everywhere it can be now, and what that comes to.
fn sign_out(account: &Account, title: &str, agent: &str, computers: &[Computer]) -> Option<Value> {
    let alone = computers.len() < 2;
    let can: Vec<&Found> = account.on.iter().filter(|found| found.sign_out().is_some_and(|action| computers[found.at].here || action["here"] != true)).collect();
    if can.is_empty() {
        return None;
    }
    let (now, later): (Vec<&Found>, Vec<&Found>) = can.into_iter().partition(|found| computers[found.at].answers());
    let names = |found: &[&Found]| listed(&found.iter().map(|found| in_words(computers[found.at].name)).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    let leaves = now.iter().chain(&later).all(|found| found.leaves());
    let (button, busy) = if leaves { ("Remove from Kuvo", "Removing…") } else { ("Sign Out", "Signing out…") };
    let mut action = json!({ "id": "signOut", "title": format!("{button}…"), "placement": "menu", "style": "destructive", "busyWords": busy });
    if now.is_empty() {
        let why = format!("{} {} answering.", names(&later), if later.len() == 1 { "isn’t" } else { "aren’t" });
        action["can"] = json!({ "why": why });
        action["detail"] = "Not answering".into();
        return Some(action);
    }
    let mut body = Vec::new();
    if !alone {
        body.push(format!("On {}.", names(&now)));
    }
    if !later.is_empty() {
        let (verb, stays) = if later.len() == 1 { ("isn’t", "stays") } else { ("aren’t", "stay") };
        body.push(format!("{} {verb} answering and {stays} as {}.", names(&later), if later.len() == 1 { "it is" } else { "they are" }));
    }
    if now.iter().any(|found| found.sign_out().is_some_and(|action| action["shared"] == true)) {
        body.push("Other apps that use the same sign-in are signed out too.".into());
    }
    let ask = if leaves {
        body.push(format!("{agent} leaves Accounts and the model picker. Sessions stay, to read. Outside Kuvo it stays as it is."));
        format!("Remove {agent} from Kuvo?")
    } else {
        body.push("What’s running on it stops. Sessions stay. They ask for another account when you continue them.".into());
        format!("Sign out of {title}?")
    };
    action["confirm"] = json!({ "title": ask, "body": body.join(" "), "button": button });
    Some(action)
}

fn account(account: &Account, service: &str, agent: &str, computers: &[Computer]) -> Value {
    let alone = computers.len() < 2;
    let first = account.on.iter().find(|found| !broken(found.entry)).unwrap_or(&account.on[0]);
    let engine = first.entry["side"] == "engine";
    let title = match text(&first.row, "title") {
        "" => format!("{agent} account"),
        title => title.to_owned(),
    };
    let sign_in_as = (!engine && first.who.is_some()).then(|| format!("Sign in as {}.", title.split(" · ").next().unwrap_or(&title)));
    let mut actions = Vec::new();
    let place = whereabouts(account, computers);
    let placed = place.is_some() && account.on.len() == 1;
    let troubles: Vec<Value> = account.on.iter().filter(|found| broken(found.entry)).map(|found| trouble(found, &computers[found.at], alone, placed, sign_in_as.as_deref(), &mut actions)).collect();
    // (Said where the check itself failed; one being read again keeps what was read last.)
    let unsure: Vec<&Found> = account.on.iter().filter(|found| found.entry["state"] == "unchecked").collect();
    let line = match unsure.first() {
        Some(found) if alone || unsure.len() == account.on.len() => sentence(text(found.entry, "line")),
        Some(_) => format!("Couldn’t check it on {} just now.", few(&unsure.iter().map(|found| computers[found.at].name).collect::<Vec<_>>())),
        None if troubles.is_empty() => text(&first.row, "line").to_owned(),
        None => String::new(),
    };
    if !alone && first.who.is_some() {
        let provider = engine.then(|| (text(first.entry, "id"), text(&first.row, "title")));
        let mut heading = Some("Sign in on");
        for (at, computer) in computers.iter().enumerate() {
            if account.on.iter().any(|found| found.at == at) {
                continue;
            }
            let way = if engine && computer.answers() && !computer.knows(true) { Way::Not("Couldn’t be read") } else { way(computer, service, provider) };
            let mut action = sign_in_action(format!("signIn@{}", computer.id), computer.name, way, sign_in_as.clone());
            if let Some(heading) = heading.take() {
                action["heading"] = heading.into();
            }
            actions.push(action);
        }
    }
    let mut divider = actions.iter().any(|action| action["placement"] == "menu");
    let named = account.on.iter().find(|found| found.action("rename").is_some() && computers[found.at].answers());
    if let Some(found) = named {
        let name = match found.label() { "" => title.as_str(), label => label };
        actions.push(json!({ "id": "rename", "title": "Rename…", "placement": "menu", "style": "default", "busyWords": "Renaming…", "divider": std::mem::take(&mut divider),
            "form": { "title": format!("Rename {title}"), "submit": "Rename", "fields": [{ "id": "label", "title": "Name", "kind": "text", "value": name }] } }));
    }
    if let Some(mut out) = sign_out(account, &title, agent, computers) {
        out["divider"] = std::mem::take(&mut divider).into();
        actions.push(out);
    }
    let on: Vec<Value> = account.on.iter().map(|found| {
        let mut on = json!({ "computer": computers[found.at].id, "account": found.entry["id"], "side": found.entry["side"].as_str().unwrap_or("agents"), "rename": found.action("rename").is_some() });
        // (By this, a client finds the row of an account it knows from the computer it asked.)
        if computers[found.at].here {
            on["here"] = true.into();
        }
        if let Some(out) = found.sign_out() {
            on["out"] = out["id"].clone();
        }
        on
    }).collect();
    let mut value = json!({ "layout": "everyAccount", "on": on });
    for key in ["glyph", "chip"] {
        if let Some(said) = account.on.iter().find_map(|found| found.row["value"].get(key)) {
            value[key] = said.clone();
        }
    }
    if let Some(chip) = account.way_in() {
        value["chip"] = chip.into();
    }
    if engine && service == "opencode" {
        // (Whose mark its row has: the provider's, by OpenCode's id for it.)
        value["provider"] = match text(first.entry, "id") { "claude-agent" => "anthropic", id => id }.into();
    }
    if let Some(place) = place {
        value["where"] = place.words.into();
        if let Some(all) = place.all {
            value["whereAll"] = all.into();
        }
    }
    if !troubles.is_empty() {
        value["troubles"] = troubles.into();
    }
    let mut row = json!({ "id": row_id(account, service, computers), "title": title, "line": line, "kind": "actions", "mark": service, "value": value, "actions": actions });
    if !unsure.is_empty() {
        row["tone"] = "warning".into();
    }
    row
}

/// The same while the account is: from who it is, never from which computers have it.
fn row_id(account: &Account, service: &str, computers: &[Computer]) -> String {
    let first = &account.on[0];
    match &first.who {
        Some(who) => format!("account-{service}-{who}-{}", if first.key { "key" } else { "plan" }),
        None => format!("account-{service}-{}-{}", computers[first.at].id, text(first.entry, "id")),
    }
}

/// The sheet that signs in to `service` on `computer` now that it's installed there.
pub fn sheet_after_install(computer: &Computer, service: &str) -> Option<Value> {
    match way(computer, service, None) {
        Way::Sheet(sheet) => Some(sheet),
        _ => None,
    }
}

/// Lines over the accounts: what's still being asked, and what's shown as it was.
fn lines(computers: &[Computer]) -> Vec<Value> {
    let reading = |computer: &Computer| computer.rows.into_iter().flatten().any(|entry| entry["metadata"]["unchecked"] == true && !text(entry, "line").starts_with("Couldn’t"));
    let told: Vec<Telling> = computers.iter().map(|computer| Telling {
        id: computer.id,
        name: computer.name,
        standing: if computer.answers() && computer.unread.is_none() && (computer.rows.is_none() || reading(computer)) { Standing::Checking } else { computer.standing },
        known: computer.rows.is_some(),
    }).collect();
    let mut lines = everywhere::not_told(&told, &NotTold { unknown: ["Its accounts aren’t known yet.", "Their accounts aren’t known yet."], shows: ["shows its accounts", "show their accounts"] });
    for computer in computers.iter().filter(|computer| computer.answers()) {
        if let Some(why) = computer.unread {
            lines.push(everywhere::line(format!("unread-{}", computer.id), if computers.len() < 2 { sentence(why) } else { format!("Some accounts on {} couldn’t be read. {}", in_words(computer.name), sentence(why)) }));
        }
    }
    lines
}

/// Every coding agent the computers know, in Accounts' order: its service, its name, and whether
/// one of them has it installed.
fn agents(computers: &[Computer]) -> Vec<(String, String, bool)> {
    let mut agents: Vec<(String, String, bool)> = Vec::new();
    for entry in computers.iter().filter_map(|computer| computer.rows).flatten().filter(|entry| program(entry)) {
        let service = match text(entry, "service") { "" => text(entry, "id"), service => service };
        match agents.iter_mut().find(|(known, _, _)| known == service) {
            Some((_, _, has)) => *has |= installed(entry),
            None => agents.push((service.to_owned(), text(entry, "name").to_owned(), installed(entry))),
        }
    }
    // (OpenCode's providers are listed also where its program isn't told on.)
    let provider = |entry: &Value| entry["side"] == "engine";
    if !agents.iter().any(|(service, _, _)| service == "opencode") && computers.iter().filter_map(|computer| computer.rows).flatten().any(provider) {
        agents.push(("opencode".into(), "OpenCode".into(), true));
    }
    agents.sort_by_key(|(service, _, _)| rank(service));
    agents
}

/// "Add Account…": every agent, those not installed anywhere after the others, and which computer
/// signs in first where there are several.
fn add(agents: &[(String, String, bool)], computers: &[Computer], first_time: bool) -> Option<Value> {
    let alone = computers.len() < 2;
    let mut menu = Vec::new();
    let mut heading = Some("Kuvo installs these for you");
    let (here, elsewhere): (Vec<_>, Vec<_>) = agents.iter().partition(|(_, _, has)| *has);
    let both = !here.is_empty() && !elsewhere.is_empty();
    for (service, name, has) in here.into_iter().chain(elsewhere) {
        let what = if service == "opencode" { "provider" } else { "account" };
        let title = if service == "opencode" { format!("{name} provider") } else { name.clone() };
        let id = format!("add-{service}");
        let mut action = if alone {
            sign_in_action(id, &title, way(&computers[0], service, None), None)
        } else {
            let choices: Vec<Value> = computers.iter().map(|computer| {
                let mut choice = json!({ "id": computer.id, "title": computer.name });
                match way(computer, service, None) {
                    Way::Sheet(sheet) => choice["accountAction"] = sheet,
                    Way::Installs => {
                        choice["aside"] = "Kuvo installs it first".into();
                        choice["submit"] = "Install".into();
                    }
                    Way::Not(why) => {
                        choice["aside"] = why.into();
                        choice["can"] = json!({ "why": why });
                    }
                }
                choice
            }).collect();
            let mut action = json!({ "id": id, "title": title, "placement": "menu", "style": "default", "busyWords": format!("Installing {name}…") });
            match choices.iter().find(|choice| choice.get("can").is_none()) {
                Some(first) => {
                    let first = first["id"].clone();
                    action["form"] = json!({ "title": format!("Add {} {name} {what}", if name.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" }),
                        "line": "Each computer signs in for itself. Where first?", "submit": "Open Browser", "behind": true,
                        "fields": [{ "id": "computer", "title": "", "kind": "choice", "look": "rows", "value": first, "choices": choices }] });
                }
                None => {
                    let why = "No computer can add one now";
                    action["can"] = json!({ "why": why });
                    action["detail"] = why.into();
                }
            }
            action
        };
        if !has && let Some(words) = heading.take() {
            action["heading"] = words.into();
            action["divider"] = both.into();
        }
        menu.push(action);
    }
    if menu.is_empty() {
        return None;
    }
    let button = json!({ "id": "add", "title": "Add Account…", "placement": "button", "style": "default", "icon": "plus", "menu": menu });
    Some(json!({ "id": "add-account", "title": "", "kind": "actions", "value": { "layout": "pageAction", "main": first_time }, "actions": [button] }))
}

/// The first time, on one computer: what's installed there and whether it can be used yet. None
/// once every agent the person installed is signed in, or an account was added.
fn first_time(computer: &Computer) -> Option<Value> {
    let rows = computer.rows?;
    if computer.unread.is_some() || rows.iter().any(|entry| entry["added"] == true || entry["side"] == "engine") {
        return None;
    }
    let here: Vec<&Value> = rows.iter().filter(|entry| program(entry) && installed(entry) && entry["service"] != "opencode").collect();
    let waits = |entry: &&Value| entry["state"] == "signedOut" && versioned(entry);
    if here.iter().any(|entry| entry["state"] == "unchecked" || entry["metadata"]["unchecked"] == true) || (!here.is_empty() && !here.iter().any(waits)) {
        return None;
    }
    let computers = std::slice::from_ref(computer);
    let mut shown: Vec<&&Value> = here.iter().filter(|entry| entry["state"] != "signedOut" || versioned(entry)).collect();
    shown.sort_by_key(|entry| rank(text(entry, "service")));
    let mut rows: Vec<Value> = shown.into_iter().map(|entry| {
        let (service, name) = (text(entry, "service"), text(entry, "name"));
        if entry["state"] == "signedOut" {
            let mut sign_in = sign_in_action("signIn".into(), "Sign In…", way(computer, service, None), None);
            sign_in["placement"] = "button".into();
            return json!({ "id": format!("agent-{service}"), "title": name, "line": "Installed. Sign in to use it.", "kind": "actions", "mark": service, "value": { "layout": "everyAccount" }, "actions": [sign_in] });
        }
        let has = Account { on: vec![Found::new(0, computer.here, entry)] };
        let mut row = account(&has, service, name, computers);
        if !broken(entry) {
            row["line"] = match has.on[0].who {
                None => "Signed in. Ready to use.".into(),
                Some(_) => format!("Signed in as {}. Ready to use.", text(&row, "title")).into(),
            };
            row["title"] = name.into();
            row["value"]["ready"] = true.into();
        }
        row
    }).collect();
    if rows.is_empty() {
        rows.push(json!({ "id": "no-agent", "title": "No coding agent is installed yet", "line": "Add an account, and Kuvo installs its agent for you.", "kind": "status" }));
    }
    Some(json!({ "id": "first-time", "title": format!("On {}", computer.name), "rows": rows }))
}

/// Accounts that are no coding agent's (GitHub for Work Queue), each once.
fn apart(computers: &[Computer]) -> Vec<Value> {
    let mut known: Vec<&Value> = Vec::new();
    for entry in computers.iter().flat_map(|computer| computer.apart) {
        if !known.iter().any(|other| other["id"] == entry["id"]) {
            known.push(entry);
        }
    }
    known.into_iter().flat_map(|entry| {
        let found: Vec<Found> = computers.iter().enumerate()
            .flat_map(|(at, computer)| computer.apart.iter().map(move |theirs| (at, computer, theirs)))
            .filter(|(_, _, theirs)| theirs["id"] == entry["id"] && theirs["state"] != "signedOut")
            .map(|(at, computer, theirs)| {
                let row = account_row(theirs, computer.here, "engine");
                let who = (theirs["state"] == "signedIn").then(|| text(theirs, "line").to_lowercase());
                Found { at, entry: theirs, row, who, key: false, plan: None, count: 1 }
            })
            .collect();
        if found.is_empty() {
            // Signed in nowhere: offered on this computer.
            return computers.iter().find(|computer| computer.here)
                .and_then(|here| here.apart.iter().find(|theirs| theirs["id"] == entry["id"]))
                .map(|theirs| account_row(theirs, true, "engine")).into_iter().collect::<Vec<_>>();
        }
        let service = entry["service"].as_str().unwrap_or("github");
        merged(found).iter().map(|has| {
            let mut row = account(has, service, text(entry, "name"), computers);
            // (No agent installs it: it's signed in to on each computer from there.)
            if let Some(actions) = row["actions"].as_array_mut() {
                actions.retain(|action| !text(action, "id").starts_with("signIn@"));
                if let Some(first) = actions.iter_mut().find(|action| action["placement"] == "menu") {
                    first["divider"] = false.into();
                }
            }
            row
        }).collect()
    }).collect()
}

/// The page. `down`: this computer's coding agents don't run (`agentsDown` of its catalog).
pub fn page(computers: &[Computer], down: &Value) -> Value {
    let mut groups = Vec::new();
    let known = agents(computers);
    let first = match computers {
        [one] if one.answers() && !down.is_object() => first_time(one),
        _ => None,
    };
    if let Some(row) = add(&known, computers, first.is_some()).filter(|_| !down.is_object() || computers.len() > 1) {
        groups.push(json!({ "id": "add", "rows": [row] }));
    }
    let said = lines(computers);
    if !said.is_empty() {
        groups.push(json!({ "id": "standing", "rows": said }));
    }
    if let Some(why) = down["message"].as_str() {
        let action = &down["action"];
        let retry = action["label"].as_str().filter(|_| action["route"] == "kuvo/agents/start")
            .map(|label| json!({ "id": "startAgents", "title": label, "placement": "button", "busyWords": "Restarting…" }));
        groups.push(json!({ "id": "agents-status", "rows": [{ "id": "coding-agents-unavailable", "title": why,
            "value": { "layout": "agentsDown" }, "kind": "actions", "tone": "warning", "actions": retry.into_iter().collect::<Vec<_>>() }] }));
    }
    match first {
        Some(first) => groups.push(first),
        None => for (service, name, _) in &known {
            let found: Vec<Found> = computers.iter().enumerate()
                .flat_map(|(at, computer)| computer.rows.into_iter().flatten().map(move |entry| (at, computer, entry)))
                .filter(|(_, _, entry)| match service.as_str() {
                    "opencode" => entry["side"] == "engine",
                    service => entry["side"] != "engine" && entry["service"] == service && installed(entry) && (entry["added"] == true || entry["state"] != "signedOut"),
                })
                .map(|(at, computer, entry)| Found::new(at, computer.here, entry))
                .collect();
            if found.is_empty() {
                continue;
            }
            let mut rows: Vec<(bool, Value)> = merged(found).iter().map(|has| (has.on[0].who.is_none(), account(has, service, name, computers))).collect();
            // (By name, those without one last.)
            let provider = service == "opencode";
            rows.sort_by_cached_key(|(nameless, row)| (*nameless && !provider, text(row, "title").to_lowercase(), text(&row["value"], "chip").to_lowercase()));
            let mut rows: Vec<Value> = rows.into_iter().map(|(_, row)| row).collect();
            tell_apart(&mut rows);
            groups.push(json!({ "id": format!("agent-{service}"), "title": name, "mark": service, "rows": rows }));
        },
    }
    let other = apart(computers);
    if !other.is_empty() {
        groups.push(json!({ "id": "other", "title": "Other Accounts", "rows": other }));
    }
    if groups.iter().all(|group| matches!(text(group, "id"), "add" | "standing")) && computers.iter().any(|computer| computer.rows.is_some()) {
        groups.push(json!({ "id": "none", "apart": true, "rows": [{ "id": "no-account", "title": "No accounts yet", "line": "Add one, and your agents can work with it.", "kind": "status" }] }));
    }
    let mut page = json!({ "id": SECTION, "title": TITLE, "groups": groups });
    if let Some(words) = needs(&page["groups"]) {
        page["needs"] = words.into();
    }
    page
}

/// What Accounts says beside its name in a sidebar: an account signed out somewhere, or one that
/// doesn't work.
fn needs(groups: &Value) -> Option<&'static str> {
    let rows = groups.as_array()?.iter().flat_map(|group| group["rows"].as_array().into_iter().flatten());
    let troubles: Vec<&Value> = rows.flat_map(|row| row["value"]["troubles"].as_array().into_iter().flatten()).collect();
    (!troubles.is_empty()).then(|| if troubles.iter().any(|trouble| text(trouble, "words").starts_with("Signed out")) { "Signed out" } else { "Needs you" })
}

/// Rows of one agent whose ids would be the same (two plans of one sign-in) get a number.
fn tell_apart(rows: &mut [Value]) {
    for at in 1..rows.len() {
        let id = text(&rows[at], "id").to_owned();
        let before = rows[..at].iter().filter(|row| text(row, "id").split('#').next() == Some(id.as_str())).count();
        if before > 0 {
            rows[at]["id"] = format!("{id}#{}", before + 1).into();
        }
    }
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    // (On every computer that has it, so it's asked.)
    super::marks::asks("*", Some("rename")),
    super::marks::asks("*", Some("startAgents")),
    super::marks::asks("*", Some("signOut")),
    super::marks::asks("add-account", Some("add-*")),
    super::marks::never("*", Some("signIn*"), "Only the person signs in: Settings › Accounts."),
    super::marks::never("*", Some("again@*"), "Only the person signs in: Settings › Accounts."),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn act(id: &str) -> Value {
        json!({ "id": id, "label": id })
    }

    fn own(service: &str, state: &str, actions: &[&str]) -> Value {
        let (id, name) = match service {
            "claude" => ("claude-code", "Claude Code"),
            "codex" => ("codex-cli", "Codex"),
            "opencode" => ("opencode-agent", "OpenCode"),
            "cursor" => ("cursor", "Grok Build"),
            other => (other, other),
        };
        json!({ "id": id, "name": name, "service": service, "state": state, "line": "", "section": "codingAgents",
            "metadata": { "version": "1.0" }, "actions": actions.iter().map(|id| act(id)).collect::<Vec<_>>() })
    }

    fn signed(service: &str, who: &str, plan: Option<&str>) -> Value {
        let mut row = own(service, "signedIn", &["signInAgain", "addAnother", "signOut"]);
        row["line"] = json!(who);
        row["metadata"]["accountShortName"] = json!(match plan { Some(plan) => format!("{plan} · {who}"), None => who.to_owned() });
        if let Some(plan) = plan {
            row["metadata"]["plan"] = json!(plan);
        }
        row
    }

    fn added(mut row: Value, id: &str, label: &str) -> Value {
        row["id"] = json!(format!("{}@{id}", text(&row, "id")));
        row["added"] = json!(true);
        row["metadata"]["accountLabel"] = json!(label);
        row["actions"] = json!([act("signInAgain"), act("rename"), act("remove")]);
        row
    }

    fn provider(id: &str, name: &str, line: &str) -> Value {
        json!({ "id": id, "name": format!("OpenCode · {name}"), "service": id, "side": "engine", "state": "signedIn", "line": line, "section": "codingAgents",
            "metadata": {}, "actions": [act("signInAgain"), act("disconnect")] })
    }

    fn at<'a>(id: &'a str, rows: &'a [Value]) -> Computer<'a> {
        Computer { id, name: if id == "mac" { "This Mac" } else { id }, here: id == "mac", rental: false, standing: Standing::Answers, rows: Some(rows), apart: &[], unread: None, down: false }
    }

    fn drawn(computers: &[Computer]) -> Value {
        page(computers, &Value::Null)
    }

    fn group<'a>(page: &'a Value, id: &str) -> &'a Vec<Value> {
        page["groups"].as_array().unwrap().iter().find(|group| group["id"] == id).unwrap_or_else(|| panic!("no {id} in {page:#}"))["rows"].as_array().unwrap()
    }

    fn action<'a>(row: &'a Value, id: &str) -> Option<&'a Value> {
        row["actions"].as_array()?.iter().find(|action| action["id"] == id)
    }

    fn said(page: &Value) -> Vec<&str> {
        page["groups"].as_array().unwrap().iter().filter(|group| group["id"] == "standing").flat_map(|group| group["rows"].as_array().unwrap()).map(|row| text(row, "title")).collect()
    }

    #[test]
    fn an_account_on_several_computers_is_one_row_that_names_where_it_is() {
        let mac = [signed("claude", "sam@example.com", Some("Max")), added(signed("claude", "sam@work.example", Some("Team")), "w", "Work")];
        let devbox = [signed("claude", "Sam@Example.com", Some("Max"))];
        let studio = [signed("claude", "sam@example.com", None)];
        let page = drawn(&[at("mac", &mac), at("devbox", &devbox), at("studio", &studio)]);
        let rows = group(&page, "agent-claude");
        assert_eq!(rows.len(), 2, "{rows:#?}");
        assert_eq!((&rows[0]["title"], &rows[0]["value"]["chip"]), (&json!("sam@example.com"), &json!("Max plan")));
        assert!(rows[0]["value"].get("where").is_none(), "nothing to say where every computer has it");
        assert_eq!(rows[1]["value"]["where"], "This Mac");
        // Signing in where it's missing: on that computer, as that account.
        let missing: Vec<_> = rows[1]["actions"].as_array().unwrap().iter().filter(|action| text(action, "id").starts_with("signIn@")).collect();
        assert_eq!(missing.iter().map(|action| text(action, "title")).collect::<Vec<_>>(), ["devbox", "studio"]);
        assert_eq!((&missing[0]["heading"], missing[1].get("heading")), (&json!("Sign in on"), None));
        let sheet = &missing[0]["accountAction"];
        assert_eq!((&sheet["computer"], &sheet["kind"], &sheet["account"], &sheet["note"]), (&json!("devbox"), &json!("addAccount"), &json!("claude-code"), &json!("Sign in as sam@work.example.")));
        // Two of three: those that have it are named, never the one without it.
        let two = drawn(&[at("mac", &mac[..1]), at("devbox", &devbox), at("studio", &[])]);
        let place = &group(&two, "agent-claude")[0]["value"];
        assert_eq!((&place["where"], place.get("whereAll")), (&json!("This Mac, devbox"), None));
        // More are counted, and named in full beside it.
        let four = drawn(&[at("mac", &mac[..1]), at("devbox", &devbox), at("studio", &studio), at("lab", &[])]);
        let place = &group(&four, "agent-claude")[0]["value"];
        assert_eq!((&place["where"], &place["whereAll"]), (&json!("3 computers"), &json!("This Mac, devbox, studio")));
        // A rented one without it isn't worth saying.
        let rented = drawn(&[at("mac", &mac[..1]), Computer { rental: true, ..at("lab", &[]) }]);
        assert!(group(&rented, "agent-claude")[0]["value"].get("where").is_none());
    }

    /// Each provider once, with its own mark, and beside its name the key or whose sign-in it is;
    /// OpenCode's word for a sign-in without a name is nobody's.
    #[test]
    fn opencodes_providers_say_the_key_or_who_and_never_a_technical_word() {
        let agent = || own("opencode", "signedIn", &["signIn"]);
        let mac = [agent(), provider("opencode-go", "OpenCode Go", "API key · 2 saved key entries"), provider("opencode", "OpenCode", "API key · 2 keys"), provider("openai", "OpenAI", "Signed in as OAuth"), provider("anthropic", "Anthropic", "From ANTHROPIC_API_KEY"), provider("mistral", "Mistral", "API key · Team · 2 accounts")];
        let lab = [agent(), provider("opencode", "OpenCode", "Signed in as Personal"), provider("openai", "OpenAI", "Signed in"), provider("github-copilot", "GitHub Copilot", "Signed in as sam-codes · 2 accounts")];
        let page = drawn(&[at("mac", &mac), at("lab", &lab)]);
        let rows = group(&page, "agent-opencode");
        let said: Vec<_> = rows.iter().map(|row| (text(row, "title"), text(&row["value"], "chip"), text(&row["value"], "where"), text(&row["value"], "provider"), text(row, "line"))).collect();
        assert_eq!(said, [
            ("Anthropic", "From ANTHROPIC_API_KEY", "This Mac", "anthropic", ""),
            ("GitHub Copilot", "sam-codes and 1 more", "lab", "github-copilot", ""),
            ("Mistral", "2 API keys · Team", "This Mac", "mistral", ""),
            ("OpenAI", "", "", "openai", ""),
            ("OpenCode", "2 API keys", "This Mac", "opencode", ""),
            ("OpenCode", "Personal", "lab", "opencode", ""),
            ("OpenCode Go", "API key", "This Mac", "opencode-go", ""),
        ]);
        assert!(!page.to_string().contains("OAuth"), "{page:#}");
        // Another number of keys elsewhere is still the same account, with no number that's wrong there.
        let one = [agent(), provider("opencode", "OpenCode", "API key")];
        let page = drawn(&[at("mac", &mac[..3]), at("lab", &one)]);
        let opencode = group(&page, "agent-opencode").iter().filter(|row| row["title"] == "OpenCode").collect::<Vec<_>>();
        assert_eq!(opencode.iter().map(|row| text(&row["value"], "chip")).collect::<Vec<_>>(), ["API key"], "{opencode:#?}");
        for (name, theirs) in [("OAuth", true), ("OAuth 2", true), ("API key 3", true), ("Personal", false), ("Team 2", false)] {
            assert_eq!(unnamed(name), theirs, "{name}");
        }
    }

    /// By name; one nobody's name is known of is called by its plan, after the others.
    #[test]
    fn accounts_are_in_the_order_of_their_names_under_their_agents_mark() {
        let default = |plan: Option<&str>| added(signed("cursor", "Default account", plan), "d", "");
        let mac = [signed("cursor", "zoe@example.com", Some("Pro")), default(Some("Plus")), added(signed("cursor", "Ann@example.com", Some("Pro")), "a", "Ann")];
        let page = drawn(&[at("mac", &mac)]);
        let rows = group(&page, "agent-cursor");
        assert_eq!(rows.iter().map(|row| (text(row, "title"), text(&row["value"], "chip"))).collect::<Vec<_>>(), [("Ann@example.com", "Pro plan"), ("zoe@example.com", "Pro plan"), ("Plus plan", "")]);
        assert_eq!(page["groups"].as_array().unwrap().iter().find(|group| group["id"] == "agent-cursor").unwrap()["mark"], "cursor");
        // With nothing known of it at all, it's still never "Default account".
        let nameless = [signed("cursor", "Default account", None)];
        let page = drawn(&[at("mac", &nameless)]);
        assert_eq!(group(&page, "agent-cursor")[0]["title"], "Grok Build account");
    }

    /// A subscription that ended isn't called signed out, and its one computer is named once.
    #[test]
    fn a_subscription_that_ended_says_so() {
        let mut openai = provider("openai", "OpenAI", "Subscription ended");
        openai["state"] = json!("ended");
        let studio = [own("opencode", "signedIn", &["signIn"]), openai];
        let page = drawn(&[at("mac", &[]), at("studio", &studio)]);
        let row = &group(&page, "agent-opencode")[0];
        let trouble = &row["value"]["troubles"][0];
        assert_eq!((&row["value"]["where"], &trouble["words"], &trouble["detail"]), (&json!("studio"), &json!("Subscription ended."), &json!("Agents can’t use it.")));
        assert_eq!(page["needs"], "Needs you");
        // An account the other computer may have too isn't placed in its row: the trouble says where.
        let mut ended = signed("claude", "sam@example.com", Some("Max"));
        ended["state"] = json!("ended");
        let ended = [ended];
        let page = drawn(&[at("studio", &ended), Computer { rows: None, standing: Standing::Checking, ..at("mac", &[]) }]);
        let row = &group(&page, "agent-claude")[0];
        assert_eq!((row["value"].get("where"), &row["value"]["troubles"][0]["words"]), (None, &json!("Signed out on studio.")));
    }

    #[test]
    fn different_agents_plans_and_keys_are_never_one_account() {
        let who = "sam@example.com";
        let mut key = own("codex", "signedIn", &["signOut"]);
        key["metadata"]["accountShortName"] = json!("OpenAI API key");
        let mut other_key = key.clone();
        other_key["metadata"]["accountShortName"] = json!("sam@example.com API key");
        let mac = [signed("claude", who, Some("Max")), signed("codex", who, Some("Plus"))];
        let devbox = [signed("claude", who, Some("Team")), other_key];
        let page = drawn(&[at("mac", &mac), at("devbox", &devbox)]);
        let claude = group(&page, "agent-claude");
        assert_eq!(claude.iter().map(|row| text(&row["value"], "chip")).collect::<Vec<_>>(), ["Max plan", "Team plan"]);
        assert_ne!(claude[0]["id"], claude[1]["id"]);
        let codex = group(&page, "agent-codex");
        assert_eq!(codex.iter().map(|row| (text(row, "title"), text(&row["value"], "chip"))).collect::<Vec<_>>(), [(who, "API key"), (who, "Plus plan")]);
        // A plan that couldn't be read isn't guessed between two it could be.
        let studio = [signed("claude", who, None)];
        let three = drawn(&[at("mac", &mac), at("devbox", &devbox), at("studio", &studio)]);
        assert_eq!(group(&three, "agent-claude").len(), 3);
        // A key's name is part of which key it is.
        let (one, two) = ([own("opencode", "signedIn", &["signIn"]), provider("openrouter", "OpenRouter", "API key · Mine")], [own("opencode", "signedIn", &["signIn"]), provider("openrouter", "OpenRouter", "API key · Team")]);
        assert_eq!(group(&drawn(&[at("mac", &one), at("devbox", &two)]), "agent-opencode").len(), 2);
        assert_eq!(group(&drawn(&[at("mac", &one), at("devbox", &one)]), "agent-opencode").len(), 1);
    }

    #[test]
    fn an_account_whose_name_isnt_known_is_never_taken_for_anothers() {
        let nameless = [signed("cursor", "Default account", None)];
        let page = drawn(&[at("mac", &nameless), at("devbox", &nameless)]);
        let rows = group(&page, "agent-cursor");
        assert_eq!(rows.iter().map(|row| text(&row["value"], "where")).collect::<Vec<_>>(), ["This Mac", "devbox"]);
        assert_ne!(rows[0]["id"], rows[1]["id"]);
        assert!(rows.iter().all(|row| !row["actions"].as_array().unwrap().iter().any(|action| text(action, "id").starts_with("signIn@"))), "nobody to sign in as");
    }

    #[test]
    fn a_sign_in_that_ended_says_where_with_its_button() {
        let who = "sam@example.com";
        let well = [signed("claude", who, Some("Max"))];
        let mut ended = signed("claude", who, Some("Max"));
        ended["state"] = json!("ended");
        ended["line"] = json!("Sign-in ended");
        let ended = [ended];
        let page = drawn(&[at("mac", &well), at("studio", &ended)]);
        let rows = group(&page, "agent-claude");
        assert_eq!(rows.len(), 1);
        assert_eq!(page["needs"], "Signed out");
        assert!(drawn(&[at("mac", &well)]).get("needs").is_none(), "all well needs nobody");
        let trouble = &rows[0]["value"]["troubles"][0];
        assert_eq!((&trouble["words"], &trouble["detail"]), (&json!("Signed out on studio."), &json!("Agents there can’t use it.")));
        let again = action(&rows[0], text(trouble, "action")).unwrap();
        assert_eq!((&again["title"], &again["accountAction"]["computer"], &again["accountAction"]["kind"]), (&json!("Sign In…"), &json!("studio"), &json!("signIn")));
        assert!(rows[0]["value"].get("where").is_none(), "said by the trouble already");
        // While that computer doesn't answer there's no button, and why.
        let mut away = at("studio", &ended);
        away.standing = Standing::Away(Some("at 14:05"));
        let page = drawn(&[at("mac", &well), away]);
        let trouble = &group(&page, "agent-claude")[0]["value"]["troubles"][0];
        assert_eq!((trouble.get("action"), &trouble["why"]), (None, &json!("Not answering")));
        // On one computer alone it needs no name.
        let page = drawn(&[at("mac", &ended)]);
        assert_eq!(group(&page, "agent-claude")[0]["value"]["troubles"][0]["words"], "Signed out.");
    }

    #[test]
    fn what_isnt_known_is_said_and_never_drawn_as_missing() {
        let mac = [signed("codex", "sam@example.com", Some("Plus"))];
        let with = |standing, rows| Computer { standing, rows, ..at("devbox", &[]) };
        let page = drawn(&[at("mac", &mac), with(Standing::Checking, None)]);
        assert_eq!(said(&page), ["Checking devbox…"]);
        assert!(group(&page, "agent-codex")[0]["value"].get("where").is_none(), "devbox may have it");
        let page = drawn(&[at("mac", &mac), with(Standing::Away(Some("at 14:05")), Some(&[]))]);
        assert_eq!(said(&page), ["devbox isn’t answering. This is how it was at 14:05."]);
        assert_eq!(group(&page, "agent-codex")[0]["value"]["where"], "This Mac");
        let there = action(&group(&page, "agent-codex")[0], "signIn@devbox").unwrap();
        assert_eq!((&there["can"]["why"], there.get("accountAction")), (&json!("Not answering"), None));
        let page = drawn(&[at("mac", &mac), with(Standing::Away(None), None)]);
        assert_eq!(said(&page), ["devbox isn’t answering. Its accounts aren’t known yet."]);
        let page = drawn(&[at("mac", &mac), with(Standing::Older, None)]);
        assert_eq!(said(&page), ["devbox shows its accounts here once it updates."]);
        let page = drawn(&[at("mac", &mac), Computer { unread: Some("OpenCode didn’t answer"), ..at("devbox", &mac) }]);
        assert_eq!(said(&page), ["Some accounts on devbox couldn’t be read. OpenCode didn’t answer."]);
        // What a computer couldn't say is never taken for missing there, nor offered.
        let with_key = [signed("codex", "sam@example.com", Some("Plus")), provider("openrouter", "OpenRouter", "API key · Team key")];
        let page = drawn(&[at("mac", &with_key), Computer { unread: Some("OpenCode didn’t answer"), ..at("devbox", &[]) }]);
        let key = &group(&page, "agent-opencode")[0];
        assert!(key["value"].get("where").is_none(), "{key:#}");
        assert_eq!(action(key, "signIn@devbox").unwrap()["can"]["why"], "Couldn’t be read");
        assert_eq!(group(&page, "agent-codex")[0]["value"]["where"], "This Mac", "its agents did answer");
        let page = drawn(&[Computer { down: true, ..at("mac", &[]) }, at("devbox", &with_key)]);
        assert!(group(&page, "agent-codex")[0]["value"].get("where").is_none(), "This Mac may have it: {page:#}");
        // With one of three not known, it's still said where it is, not that it's nowhere else.
        let page = drawn(&[at("mac", &mac), at("devbox", &[]), Computer { rows: None, standing: Standing::Older, ..at("mini", &[]) }]);
        assert_eq!(group(&page, "agent-codex")[0]["value"]["where"], "This Mac");
        // Nothing known at all: no claim that there are none.
        let page = drawn(&[with(Standing::Checking, None)]);
        assert!(!page.to_string().contains("No accounts yet"), "{page:#}");
    }

    #[test]
    fn signing_out_says_where_and_what_it_comes_to() {
        let who = "sam@example.com";
        let mut shared = signed("codex", who, Some("Plus"));
        shared["actions"][2]["shared"] = json!(true);
        let (mac, devbox) = ([shared], [signed("codex", who, Some("Plus"))]);
        let out = |computers: &[Computer]| action(&group(&drawn(computers), "agent-codex")[0], "signOut").cloned().unwrap();
        let both = out(&[at("mac", &mac), at("devbox", &devbox)]);
        assert_eq!(both["confirm"]["title"], "Sign out of sam@example.com?");
        let body = text(&both["confirm"], "body");
        assert!(body.starts_with("On this Mac and devbox. Other apps that use the same sign-in are signed out too."), "{body}");
        let one_away = out(&[at("mac", &mac), Computer { standing: Standing::Away(None), ..at("devbox", &devbox) }]);
        assert!(text(&one_away["confirm"], "body").starts_with("On this Mac. devbox isn’t answering and stays as it is."), "{one_away:#}");
        let away = out(&[at("mac", &[]), Computer { standing: Standing::Away(None), ..at("devbox", &devbox) }]);
        assert_eq!((away.get("confirm"), &away["can"]["why"]), (None, &json!("devbox isn’t answering.")));
        // An agent only its own program signs out can still be taken out of Kuvo.
        let mut own_only = signed("cursor", who, None);
        own_only["actions"] = json!([act("remove")]);
        let rows = [own_only];
        let page = drawn(&[at("mac", &rows)]);
        let leaves = action(&group(&page, "agent-cursor")[0], "signOut").unwrap();
        assert_eq!((&leaves["title"], &leaves["confirm"]["title"]), (&json!("Remove from Kuvo…"), &json!("Remove Grok Build from Kuvo?")));
    }

    #[test]
    fn adding_an_account_asks_where_and_installs_what_isnt_there() {
        let missing = json!({ "id": "antigravity", "name": "Antigravity", "service": "antigravity", "state": "signedOut", "section": "addCodingAgent", "actions": [act("install")], "metadata": {} });
        let rows = [signed("claude", "sam@example.com", Some("Max")), missing];
        let menu = |page: &Value| group(page, "add")[0]["actions"][0]["menu"].as_array().unwrap().clone();
        let one = menu(&drawn(&[at("mac", &rows)]));
        assert_eq!(one.iter().map(|each| (text(each, "title"), each["heading"].as_str())).collect::<Vec<_>>(), [("Claude Code", None), ("Antigravity", Some("Kuvo installs these for you"))]);
        assert_eq!((&one[0]["accountAction"]["kind"], one[1].get("accountAction")), (&json!("addAccount"), None), "Kuvo installs it, then its sheet opens");
        let several = menu(&drawn(&[at("mac", &rows), Computer { standing: Standing::Away(None), ..at("devbox", &rows) }]));
        let form = &several[0]["form"];
        assert_eq!((&form["title"], &form["line"], &form["submit"]), (&json!("Add a Claude Code account"), &json!("Each computer signs in for itself. Where first?"), &json!("Open Browser")));
        let choices = form["fields"][0]["choices"].as_array().unwrap();
        assert_eq!((&choices[0]["id"], choices[0]["accountAction"].is_object()), (&json!("mac"), true));
        assert_eq!((&choices[1]["can"]["why"], &choices[1]["aside"]), (&json!("Not answering"), &json!("Not answering")));
        let installs = &several[1]["form"]["fields"][0]["choices"][0];
        assert_eq!((&installs["aside"], &installs["submit"], &several[1]["busyWords"]), (&json!("Kuvo installs it first"), &json!("Install"), &json!("Installing Antigravity…")));
    }

    #[test]
    fn the_first_time_says_what_is_installed_and_what_can_be_used() {
        let rows = [own("claude", "signedOut", &["signIn"]), signed("codex", "sam@example.com", Some("Plus")), own("opencode", "signedOut", &["signIn"])];
        let page = drawn(&[at("mac", &rows)]);
        let first = group(&page, "first-time");
        assert_eq!(first.iter().map(|row| (text(row, "title"), text(row, "line"))).collect::<Vec<_>>(), [("Claude Code", "Installed. Sign in to use it."), ("Codex", "Signed in as sam@example.com. Ready to use.")]);
        assert_eq!((action(&first[0], "signIn").unwrap()["title"].as_str(), &first[1]["value"]["ready"]), (Some("Sign In…"), &json!(true)));
        assert!(action(&first[1], "signOut").is_some());
        assert_eq!(group(&page, "add")[0]["value"]["main"], true);
        // Once each installed agent is signed in, it's the page as always.
        let page = drawn(&[at("mac", &rows[1..])]);
        assert_eq!(group(&page, "agent-codex")[0]["title"], "sam@example.com");
        // One being read again isn't called signed out.
        let mut reading = rows.clone();
        reading[0]["metadata"]["unchecked"] = json!(true);
        let page = drawn(&[at("mac", &reading)]);
        assert!(!page.to_string().contains("Sign in to use it"));
        assert_eq!(said(&page), ["Checking this Mac…"]);
    }

    #[test]
    fn every_agent_is_listed_by_the_same_rule() {
        let agents = ["claude", "codex", "antigravity", "cursor", "kilo"];
        let rows: Vec<Value> = agents.iter().map(|agent| signed(agent, "sam@example.com", None)).collect();
        let mut all = rows.clone();
        all.push(own("opencode", "signedIn", &["signIn"]));
        all.push(provider("openrouter", "OpenRouter", "API key"));
        let page = drawn(&[at("mac", &all), at("devbox", &rows[..1])]);
        for agent in agents.into_iter().skip(1).chain(["opencode"]) {
            let row = &group(&page, &format!("agent-{agent}"))[0];
            assert_eq!(row["value"]["where"], "This Mac", "{agent}");
            assert!(action(row, "signOut").is_some(), "{agent}");
        }
    }
}
