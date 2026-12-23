//! Updates across all of a person's computers: one line while every one has the newest Kuvo, a row
//! for each that differs (getting it, couldn't, away), a row for each coding agent with a newer
//! version where they're updated by hand, and how new versions are installed. Made from what each
//! computer's updater says of itself and what each tells of its agents.

use std::cmp::Ordering;

use serde_json::{Value, json};

use super::storage::apart;
use super::{in_words, titled};
use crate::display_words::listed;
use crate::release_version::order;

pub const SECTION: &str = "updates";
const TITLE: &str = "Updates";
/// The row of how Kuvo's own versions are installed, and what it can be.
pub const KUVO: &str = "kuvo-versions";
pub const RELEASES: &str = "releases";
pub const BETAS: &str = "betas";
/// The row of the coding agents' (`AgentUpdates`).
pub const AGENTS: &str = "agent-versions";
/// The first row's way to look for a new version now, on every computer, and get it.
pub const LOOK: &str = "look";
/// A computer's way to try again at once.
pub const AGAIN: &str = "again";

/// How the coding agents get new versions, on every computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentUpdates {
    /// They update by themselves as they run.
    Itself,
    /// That, and those with early versions get them too.
    Early,
    /// Each stays as it is until a person updates it.
    #[default]
    Asks,
}

impl AgentUpdates {
    pub const ALL: [Self; 3] = [Self::Itself, Self::Early, Self::Asks];

    pub fn id(self) -> &'static str {
        match self {
            Self::Itself => "itself",
            Self::Early => "early",
            Self::Asks => "asks",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Itself => "By itself",
            Self::Early => "By itself, early versions too",
            Self::Asks => "When I say so",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|each| each.id() == id)
    }
}

/// What a computer's updater is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    /// Looking for a newer release (told of the computer this is alone).
    Looking,
    /// Downloading one, or making it ready.
    Preparing,
    Installing,
}

/// Why a computer isn't on the newest Kuvo, where something is in the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble<'a> {
    /// It couldn't get the release ready: tried again every minute or so.
    Failed(&'a str),
    /// The release didn't work there, and it went back: that one is never tried again.
    WentBack(&'a str),
    /// It couldn't look for one: tried again within half an hour.
    Look { cause: &'a str, host: Option<&'a str>, status: Option<u16> },
    /// It doesn't take the one it found, or doesn't look.
    Blocked(&'a str),
}

/// How a computer's own Kuvo stands, as its updater said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kuvo<'a> {
    pub runs: Option<&'a str>,
    /// Whether it gets betas: as a person chose, else as the version it runs is one.
    pub betas: bool,
    /// A newer release it knows of or is getting.
    pub next: Option<&'a str>,
    pub doing: Option<Doing>,
    pub trouble: Option<Trouble<'a>>,
    /// It never looked for one, as when it has just started for the first time.
    pub never_looked: bool,
}

/// One computer, this one first.
#[derive(Clone, Debug)]
pub struct Computer<'a> {
    pub id: &'a str,
    /// As a title says it: "This Mac", "devbox".
    pub name: &'a str,
    pub here: bool,
    /// It doesn't answer: `kuvo` is how it was.
    pub away: bool,
    /// Its updates are asked for from here (none from an older Kuvo, or one that doesn't answer).
    pub can: bool,
    pub kuvo: Kuvo<'a>,
    /// Its coding agents' rows (`every_account`), where they're known as they are now.
    pub agents: Option<&'a [Value]>,
}

/// The two choices, and what's said of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chosen {
    /// None: nobody chose, and each computer goes on with the kind it has.
    pub betas: Option<bool>,
    pub agents: AgentUpdates,
    /// How agents here were updated before the setup's choice counted here too, until it was seen.
    pub agents_before: Option<AgentUpdates>,
}

fn is_beta(version: &str) -> bool {
    version.contains("-beta.")
}

fn newer(version: &str, than: &str) -> bool {
    order(version) > order(than)
}

impl<'a> Computer<'a> {
    /// Whether it's behind what it gets, of the versions the computers know.
    fn behind(&self, known: &[&'a str]) -> Option<&'a str> {
        let newest = known.iter().copied().filter(|version| self.kuvo.betas || !is_beta(version)).max_by_key(|version| order(version))?;
        self.kuvo.runs.is_none_or(|runs| newer(newest, runs)).then_some(newest)
    }
}

/// The computers' names in a sentence, or at its start.
fn names(computers: &[&Computer]) -> String {
    let names: Vec<String> = computers.iter().map(|computer| in_words(computer.name)).collect();
    listed(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

fn starting(words: String, first: &Computer) -> String {
    // ("This Mac" starts one as its title does; a computer's own name stays as it's written.)
    if first.here { format!("{}{}", first.name, words.strip_prefix(&in_words(first.name)).unwrap_or_default()) } else { words }
}

fn sentence(words: &str) -> String {
    let words = words.trim();
    if words.ends_with(['.', '!', '?', '…']) { words.to_owned() } else { format!("{words}.") }
}

/// Why it couldn't look, and that it does again.
fn looked(here: bool, cause: &str, host: Option<&str>, status: Option<u16>) -> String {
    let its = if here { "your" } else { "its" };
    let why = match (cause, host, status) {
        ("lookup", Some(host), _) => format!("The address {host} can’t be found. Check {its} DNS settings."),
        ("lookup", None, _) => format!("Kuvo’s update server can’t be found. Check {its} DNS settings."),
        ("answer", _, Some(status)) => format!("Kuvo’s update server answered with an error ({status})."),
        ("connect", ..) => format!("Kuvo’s update server can’t be reached. Check {its} internet connection."),
        ("timeout", ..) => "Kuvo’s update server didn’t answer in time.".to_owned(),
        _ => "Kuvo’s update server couldn’t be asked.".to_owned(),
    };
    format!("{why} It tries again by itself within half an hour.")
}

/// What comes before a row's words: how what it tells of stands, or an icon.
enum Before {
    Going,
    Done,
    Failed,
    Icon(&'static str),
}

fn row(id: impl Into<String>, before: Before, title: impl Into<String>, line: impl Into<String>) -> Value {
    let mut row = json!({ "id": id.into(), "title": title.into(), "line": line.into(), "kind": "status" });
    match before {
        Before::Going => row["state"] = "going".into(),
        Before::Done => row["state"] = "done".into(),
        Before::Failed => row["state"] = "failed".into(),
        Before::Icon(icon) => {
            row["icon"] = icon.into();
            row["plainIcon"] = true.into();
        }
    }
    row
}

fn with_button(mut row: Value, id: &str, title: &str, busy: &str, why_not: Option<&str>) -> Value {
    row["kind"] = "actions".into();
    row["actions"] = json!([{ "id": id, "title": title, "placement": "button", "style": "default", "busyWords": busy }]);
    if let Some(why) = why_not {
        row["actions"][0]["can"] = json!({ "why": why });
    }
    row
}

fn look(row: Value) -> Value {
    with_button(row, LOOK, "Check Now", "Looking…", None)
}

/// The first row: that all have the newest, or how looking for it went. None where the only
/// computer's own row says it all.
fn first(computers: &[Computer], known: &[&str], all: usize) -> Option<Value> {
    let here = computers.iter().find(|computer| computer.here)?;
    let id = "kuvo";
    let has: Vec<&Computer> = computers.iter().filter(|computer| computer.kuvo.runs.is_some() && computer.behind(known).is_none()).collect();
    let mut versions: Vec<&str> = has.iter().filter_map(|computer| computer.kuvo.runs).collect();
    versions.sort_by_key(|version| std::cmp::Reverse(order(version)));
    versions.dedup();
    let versions = listed(&versions);
    if here.kuvo.doing == Some(Doing::Looking) {
        let mut looking = look(row(id, Before::Going, "Looking for updates…", versions));
        looking["actions"][0]["can"] = json!({ "why": "It’s looking already." });
        return Some(looking);
    }
    match &here.kuvo.trouble {
        Some(Trouble::Look { cause, host, status }) => {
            return Some(look(row(id, Before::Failed, "Couldn’t look for updates", looked(true, cause, *host, *status))));
        }
        Some(Trouble::Blocked(why)) => {
            return Some(row(id, Before::Failed, format!("{} doesn’t get updates", here.name), sentence(why)));
        }
        _ => {}
    }
    if here.kuvo.never_looked && here.behind(known).is_none() {
        return Some(look(row(id, Before::Icon("clock"), "Kuvo hasn’t looked for updates yet", versions)));
    }
    let who = match has.as_slice() {
        [] if all == 1 => return None,
        [] => {
            let newest = known.iter().copied().max_by_key(|version| order(version))?;
            return Some(look(row(id, Before::Icon("download"), format!("Kuvo {newest} is out"), "Your computers get it by themselves.")));
        }
        [one] => format!("{} has", one.name),
        both if both.len() == all && all == 2 => "Both computers have".to_owned(),
        every if every.len() == all => format!("All {all} computers have"),
        some => format!("{} computers have", some.len()),
    };
    Some(look(row(id, Before::Done, format!("{who} the newest Kuvo"), versions)))
}

/// A computer that's behind, and what comes next there. `said`: that they update by themselves
/// is told over it.
fn behind(computer: &Computer, newest: &str, said: bool) -> Value {
    let Computer { name, kuvo, .. } = computer;
    let id = format!("computer-{}", computer.id);
    let next = kuvo.next.filter(|next| !newer(newest, next)).unwrap_or(newest);
    let has = kuvo.runs.map(|runs| format!("It has {runs}.")).unwrap_or_default();
    let warning = |title: String, line: String| row(id.clone(), Before::Failed, title, line);
    let again = |row: Value| if computer.can { with_button(row, AGAIN, "Try Again", "Trying again…", None) } else { row };
    match (kuvo.doing, &kuvo.trouble) {
        (Some(Doing::Installing), _) => row(id, Before::Going, format!("{name} is updating"), format!("It starts Kuvo {next} now. What its agents do goes on.")),
        (Some(Doing::Preparing), _) => row(id, Before::Going, format!("{name} is updating"), format!("It’s getting Kuvo {next} ready.")),
        (_, Some(Trouble::Failed(why))) => again(warning(format!("{name} couldn’t update"), format!("{} It tries again by itself in a minute.", sentence(why)))),
        (_, Some(Trouble::WentBack(why))) => {
            let runs = kuvo.runs.unwrap_or("the version before");
            warning(format!("{name} went back to {runs}"), format!("Kuvo {next} didn’t work there. {} It gets the next version by itself.", sentence(why)))
        }
        (_, Some(Trouble::Look { cause, host, status })) => again(warning(format!("{name} couldn’t look for updates"), looked(computer.here, cause, *host, *status))),
        (_, Some(Trouble::Blocked(why))) => warning(format!("{name} doesn’t get updates"), sentence(why)),
        _ if kuvo.runs.is_none() => row(id, Before::Icon("clock"), format!("{name} hasn’t said which Kuvo it has"), ""),
        _ => row(id, Before::Icon("clock"), format!("{name} gets Kuvo {next} next"), if said { has } else { format!("{has} It updates by itself.") }),
    }
}

/// Those that don't answer and don't have the newest, on one row.
fn away(computers: &[&Computer]) -> Option<Value> {
    let first = computers.first()?;
    let one = computers.len() == 1;
    let line = first.kuvo.runs.filter(|_| one).map(|runs| format!("It has {runs}.")).unwrap_or_default();
    let title = format!("{} {} back", starting(names(computers), first), if one { "updates when it’s" } else { "update when they’re" });
    Some(row("away", Before::Icon("clock"), title, line))
}

/// A coding agent on one computer, where its version is behind, moving or stuck.
struct Agent<'a> {
    computer: &'a Computer<'a>,
    entry: &'a Value,
}

impl<'a> Agent<'a> {
    fn meta(&self) -> &'a Value {
        &self.entry["metadata"]
    }

    fn update(&self) -> &'a Value {
        &self.meta()["programUpdate"]
    }

    fn version(&self) -> &'a str {
        self.meta()["version"].as_str().unwrap_or("an older version")
    }

    fn outdated(&self) -> bool {
        self.meta()["outdated"] == true && self.meta()["latestVersion"].is_string()
    }

    fn updates(&self) -> bool {
        self.entry["actions"].as_array().into_iter().flatten().any(|action| action["id"] == "update")
    }
}

/// Program versions by their numbers, as far as they have them ("0.180.0", "2025.9.1", "1.2.3-alpha.4").
fn by_numbers(a: &str, b: &str) -> Ordering {
    let numbers = |version: &str| version.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse::<u64>().ok()).collect::<Vec<_>>();
    numbers(a).cmp(&numbers(b))
}

/// "0.179.0 on this Mac and devbox", each version once.
fn versions_on(agents: &[&Agent], alone: bool) -> String {
    let mut groups: Vec<(&str, Vec<&Computer>)> = Vec::new();
    for agent in agents {
        match groups.iter_mut().find(|(version, _)| *version == agent.version()) {
            Some((_, on)) => on.push(agent.computer),
            None => groups.push((agent.version(), vec![agent.computer])),
        }
    }
    if alone {
        return groups.first().map(|(version, _)| (*version).to_owned()).unwrap_or_default();
    }
    let said: Vec<String> = groups.iter().map(|(version, on)| format!("{version} on {}", names(on))).collect();
    listed(&said.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The coding agents with something to say, once for all computers: where they're updated by hand,
/// each with a newer version; else only one that's updating, couldn't or isn't Kuvo's to update.
fn agents(computers: &[Computer], by_hand: bool) -> Vec<Value> {
    let alone = computers.len() == 1;
    let mut services: Vec<(&str, Vec<Agent>)> = Vec::new();
    for computer in computers {
        for entry in computer.agents.into_iter().flatten() {
            if entry["side"] == "engine" || entry["added"] == true || entry["section"] == "addCodingAgent" || entry["state"] == "notInstalled" {
                continue;
            }
            let service = entry["service"].as_str().or_else(|| entry["id"].as_str()).unwrap_or_default();
            let agent = Agent { computer, entry };
            match services.iter_mut().find(|(known, _)| *known == service) {
                Some((_, on)) => on.push(agent),
                None => services.push((service, vec![agent])),
            }
        }
    }
    services.sort_by_key(|(service, _)| super::every_account::rank(service));
    services.into_iter().filter_map(|(service, on)| {
        let updating: Vec<&Agent> = on.iter().filter(|agent| agent.update()["state"] == "updating").collect();
        let failed: Vec<&Agent> = on.iter().filter(|agent| agent.update()["state"] == "failed").collect();
        let behind: Vec<&Agent> = on.iter()
            .filter(|agent| agent.update()["state"] == "updating" || agent.outdated() && (by_hand || !updating.is_empty() || !failed.is_empty() || !agent.updates()))
            .collect();
        if failed.is_empty() && behind.is_empty() {
            return None;
        }
        let name = on[0].entry["name"].as_str().unwrap_or_default();
        let latest = on.iter().filter(|agent| agent.outdated() || agent.update()["state"] == "updating").filter_map(|agent| agent.meta()["latestVersion"].as_str()).max_by(|a, b| by_numbers(a, b));
        let (title, line) = if let (Some(first), true) = (failed.first(), updating.is_empty()) {
            let place = if alone { String::new() } else { format!(" on {}", names(&failed.iter().map(|agent| agent.computer).collect::<Vec<_>>())) };
            let why = first.update()["reason"].as_str().map(str::trim).filter(|why| !why.is_empty() && !why.contains(['\n', '\r']));
            (format!("{name} couldn’t update{place}"), why.map(sentence).unwrap_or_else(|| "It said nothing of why.".to_owned()))
        } else {
            let title = latest.map_or_else(|| format!("{name} is updating"), |latest| format!("{name} {latest} is out"));
            (title, format!("You have {}.", versions_on(&behind, alone)))
        };
        let can: Vec<&&Agent> = behind.iter().chain(&failed).filter(|agent| agent.updates() && agent.computer.can).collect();
        // (Each once: one that failed is behind too.)
        let mut targets: Vec<Value> = Vec::new();
        for agent in &can {
            let target = json!({ "computer": agent.computer.id, "account": agent.entry["id"] });
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        let own: Vec<&Computer> = behind.iter().filter(|agent| !agent.updates() && agent.update()["state"] != "updating").map(|agent| agent.computer).collect();
        let line = match own.as_slice() {
            [] => line,
            own if alone || own.len() == behind.len() => format!("{line} Update it the way you installed it."),
            own => format!("{line} On {} update it the way you installed it.", names(own)),
        };
        let mut row = json!({ "id": format!("agent-{service}"), "title": title, "line": line, "kind": "status", "mark": service });
        if !failed.is_empty() && updating.is_empty() {
            row["tone"] = "warning".into();
        }
        if !updating.is_empty() {
            row["busy"] = "Updating…".into();
        } else if !targets.is_empty() {
            row = with_button(row, "update", if failed.is_empty() { "Update" } else { "Try Again" }, "Updating…", None);
            row["value"] = json!({ "on": targets });
        }
        Some(row)
    }).collect()
}

/// How new versions are installed: one choice for Kuvo and one for the coding agents, on every computer.
fn choices(computers: &[Computer], chosen: &Chosen) -> Value {
    let betas = chosen.betas.unwrap_or_else(|| computers.iter().find(|computer| computer.here).is_some_and(|here| here.kuvo.betas));
    let mut kuvo = json!({ "id": KUVO, "title": "Kuvo", "kind": "choice", "can": true, "value": if betas { BETAS } else { RELEASES },
        "choices": [{ "id": RELEASES, "title": "By itself" }, { "id": BETAS, "title": "By itself, betas too", "line": "Can have bugs." }],
        "keywords": ["beta", "betas", "release", "automatic updates"] });
    if !betas {
        let on: Vec<&Computer> = computers.iter().filter(|computer| computer.kuvo.runs.is_some_and(is_beta)).collect();
        if let Some(first) = on.first() {
            let one = on.len() == 1;
            kuvo["line"] = format!("{} {} until a newer full version is out.", starting(names(&on), first), if one { "keeps the beta it has" } else { "keep the beta they have" }).into();
        }
    }
    let mut agents = json!({ "id": AGENTS, "title": "Coding agents", "kind": "choice", "can": true, "value": chosen.agents.id(),
        "choices": AgentUpdates::ALL.map(|each| {
            let mut choice = json!({ "id": each.id(), "title": each.title() });
            if each == AgentUpdates::Early { choice["line"] = "Can have bugs.".into(); }
            choice
        }),
        "keywords": ["agents", "automatic updates", "early versions"] });
    if let Some(before) = chosen.agents_before.filter(|before| *before != chosen.agents) {
        let here = computers.iter().find(|computer| computer.here).map_or("this computer", |here| here.name);
        let (now, was) = match (chosen.agents, before) {
            (AgentUpdates::Asks, _) => ("wait for you", "updated by themselves"),
            (_, AgentUpdates::Asks) => ("update by themselves", "waited for you"),
            (AgentUpdates::Early, _) => ("get early versions too", "didn’t"),
            _ => ("don’t get early versions", "did"),
        };
        agents["line"] = format!("Agents on {} now {now}, as on your other {}. Before, they {was}.", in_words(here), if computers.len() > 2 { "computers" } else { "computer" }).into();
    }
    titled("install", "Install New Versions", vec![kuvo, agents])
}

pub fn page(computers: &[Computer], chosen: &Chosen) -> Value {
    let known: Vec<&str> = computers.iter().flat_map(|computer| [computer.kuvo.runs, computer.kuvo.next]).flatten().filter(|version| order(version).is_some()).collect();
    let mut rows: Vec<Value> = first(computers, &known, computers.len()).into_iter().collect();
    let told = rows.first().is_some_and(|row| row["icon"] == "download");
    let mut gone = Vec::new();
    for computer in computers {
        let Some(newest) = computer.behind(&known) else { continue };
        if computer.away {
            gone.push(computer);
        // (What keeps the computer this is from looking is told in the first row.)
        } else if !(computer.here && matches!(computer.kuvo.trouble, Some(Trouble::Look { .. } | Trouble::Blocked(_)))) {
            let mut row = behind(computer, newest, told);
            if computers.len() == 1 && row["kind"] == "status" && row["icon"] == "clock" {
                row = look(row);
            }
            rows.push(row);
        }
    }
    rows.extend(away(&gone));
    rows.extend(agents(computers, chosen.agents == AgentUpdates::Asks));
    super::page(SECTION, TITLE, vec![apart("versions", rows), choices(computers, chosen)])
}

/// What an agent may do on this page by itself (`marks`).
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks(KUVO, None),
    super::marks::asks(AGENTS, None),
    super::marks::asks("*", Some(LOOK)),
    super::marks::asks("*", Some(AGAIN)),
    super::marks::asks("agent-*", Some("update")),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn computer<'a>(id: &'a str, name: &'a str, runs: &'a str) -> Computer<'a> {
        Computer { id, name, here: id == "here", away: false, can: true, kuvo: Kuvo { runs: Some(runs), betas: is_beta(runs), ..Kuvo::default() }, agents: None }
    }

    fn three<'a>() -> [Computer<'a>; 3] {
        [computer("here", "This Mac", "0.8.0-beta.102"), computer("devbox", "devbox", "0.8.0-beta.102"), computer("mini", "studio-mini", "0.8.0-beta.102")]
    }

    fn drawn(computers: &[Computer], chosen: &Chosen) -> Vec<Value> {
        page(computers, chosen)["groups"][0]["rows"].as_array().unwrap().clone()
    }

    fn said(rows: &[Value]) -> Vec<(String, String)> {
        rows.iter().map(|row| (row["title"].as_str().unwrap().to_owned(), row["line"].as_str().unwrap().to_owned())).collect()
    }

    fn says(title: &str, line: &str) -> (String, String) {
        (title.to_owned(), line.to_owned())
    }

    fn buttons(row: &Value) -> Vec<&str> {
        row["actions"].as_array().into_iter().flatten().filter_map(|action| action["title"].as_str()).collect()
    }

    #[test]
    fn all_well_is_one_line() {
        let computers = three();
        let version = "0.8.0-beta.102";
        for (of, title) in [(&computers[..1], "This Mac has the newest Kuvo"), (&computers[..2], "Both computers have the newest Kuvo"), (&computers[..], "All 3 computers have the newest Kuvo")] {
            let rows = drawn(of, &Chosen::default());
            assert_eq!(said(&rows), [says(title, version)]);
            assert_eq!(buttons(&rows[0]), ["Check Now"]);
        }
    }

    #[test]
    fn only_computers_that_differ_have_a_row_and_each_says_what_comes_next() {
        let mut computers = three();
        computers[0].kuvo.runs = Some("0.8.0-beta.103");
        computers[1].kuvo.trouble = Some(Trouble::Failed("The disk was full while it got the new version"));
        computers[2].away = true;
        let rows = drawn(&computers, &Chosen::default());
        assert_eq!(said(&rows), [
            says("This Mac has the newest Kuvo", "0.8.0-beta.103"),
            says("devbox couldn’t update", "The disk was full while it got the new version. It tries again by itself in a minute."),
            says("studio-mini updates when it’s back", "It has 0.8.0-beta.102."),
        ]);
        assert_eq!((buttons(&rows[1]), buttons(&rows[2])), (vec!["Try Again"], vec![]));

        let mut each = |kuvo: Kuvo<'static>, title: &str, line: &str, button: &[&str]| {
            computers[1].kuvo = Kuvo { runs: Some("0.8.0-beta.102"), betas: true, ..kuvo };
            let rows = drawn(&computers, &Chosen::default());
            assert_eq!(said(&rows)[1], says(title, line));
            assert_eq!(buttons(&rows[1]), button);
        };
        each(Kuvo::default(), "devbox gets Kuvo 0.8.0-beta.103 next", "It has 0.8.0-beta.102. It updates by itself.", &[]);
        each(Kuvo { doing: Some(Doing::Preparing), ..Kuvo::default() }, "devbox is updating", "It’s getting Kuvo 0.8.0-beta.103 ready.", &[]);
        each(Kuvo { doing: Some(Doing::Installing), trouble: Some(Trouble::Failed("before")), ..Kuvo::default() }, "devbox is updating", "It starts Kuvo 0.8.0-beta.103 now. What its agents do goes on.", &[]);
        // A release that didn't work there is never taken again: nothing to press.
        each(Kuvo { trouble: Some(Trouble::WentBack("It didn’t start in time")), ..Kuvo::default() }, "devbox went back to 0.8.0-beta.102",
            "Kuvo 0.8.0-beta.103 didn’t work there. It didn’t start in time. It gets the next version by itself.", &[]);
        each(Kuvo { trouble: Some(Trouble::Look { cause: "lookup", host: Some("github.com"), status: None }), ..Kuvo::default() }, "devbox couldn’t look for updates",
            "The address github.com can’t be found. Check its DNS settings. It tries again by itself within half an hour.", &["Try Again"]);
        each(Kuvo { trouble: Some(Trouble::Blocked("Updates aren’t set up there")), ..Kuvo::default() }, "devbox doesn’t get updates", "Updates aren’t set up there.", &[]);
    }

    #[test]
    fn nothing_can_be_tried_again_on_one_that_cant_be_asked() {
        let mut computers = three();
        computers[0].kuvo.runs = Some("0.8.0-beta.103");
        computers[1].kuvo.trouble = Some(Trouble::Failed("The disk was full"));
        computers[1].can = false;
        assert!(buttons(&drawn(&computers, &Chosen::default())[1]).is_empty());
    }

    #[test]
    fn one_that_was_away_with_the_newest_counts_and_several_that_dont_share_a_row() {
        let mut computers = three();
        computers[2].away = true;
        assert_eq!(said(&drawn(&computers, &Chosen::default()))[0].0, "All 3 computers have the newest Kuvo");
        computers[0].kuvo.runs = Some("0.8.0-beta.103");
        computers[1].away = true;
        assert_eq!(said(&drawn(&computers, &Chosen::default()))[1], says("devbox and studio-mini update when they’re back", ""));
    }

    #[test]
    fn a_new_version_nobody_has_yet_is_said_once_and_alone_in_its_own_row() {
        let mut computers = three();
        for computer in &mut computers {
            computer.kuvo.next = Some("0.8.0-beta.103");
        }
        assert_eq!(said(&drawn(&computers, &Chosen::default()))[0], says("Kuvo 0.8.0-beta.103 is out", "Your computers get it by themselves."));
        assert_eq!(said(&drawn(&computers, &Chosen::default()))[1], says("This Mac gets Kuvo 0.8.0-beta.103 next", "It has 0.8.0-beta.102."));
        let rows = drawn(&computers[..1], &Chosen::default());
        assert_eq!(said(&rows), [says("This Mac gets Kuvo 0.8.0-beta.103 next", "It has 0.8.0-beta.102. It updates by itself.")]);
        assert_eq!(buttons(&rows[0]), ["Check Now"]);
    }

    #[test]
    fn looking_and_not_being_able_to_are_said_of_the_computer_this_is() {
        let mut computers = three();
        computers[0].kuvo.doing = Some(Doing::Looking);
        let rows = drawn(&computers, &Chosen::default());
        assert_eq!(rows[0]["title"], "Looking for updates…");
        assert!(rows[0]["actions"][0]["can"]["why"].is_string());
        computers[0].kuvo.doing = None;
        computers[0].kuvo.trouble = Some(Trouble::Look { cause: "unknown", host: None, status: None });
        // (Another has a newer one: this one can't look, said once.)
        computers[1].kuvo.runs = Some("0.8.0-beta.103");
        let rows = drawn(&computers[..2], &Chosen::default());
        assert_eq!(said(&rows), [says("Couldn’t look for updates", "Kuvo’s update server couldn’t be asked. It tries again by itself within half an hour.")]);
        computers[0].kuvo.trouble = Some(Trouble::Look { cause: "lookup", host: None, status: None });
        assert_eq!(said(&drawn(&computers[..2], &Chosen::default()))[0].1, "Kuvo’s update server can’t be found. Check your DNS settings. It tries again by itself within half an hour.");
        assert_eq!(buttons(&rows[0]), ["Check Now"]);
    }

    #[test]
    fn a_beta_is_no_newer_version_for_a_computer_that_gets_full_releases() {
        let mut computers = three();
        computers[0].kuvo = Kuvo { runs: Some("0.8.0"), ..Kuvo::default() };
        computers[1].kuvo = Kuvo { runs: Some("0.8.1-beta.2"), ..Kuvo::default() };
        let page = page(&computers[..2], &Chosen { betas: Some(false), ..Chosen::default() });
        assert_eq!(said(page["groups"][0]["rows"].as_array().unwrap()), [says("Both computers have the newest Kuvo", "0.8.1-beta.2 and 0.8.0")]);
        let row = &page["groups"][1]["rows"][0];
        assert_eq!((&row["value"], &row["line"]), (&json!(RELEASES), &json!("devbox keeps the beta it has until a newer full version is out.")));
    }

    fn codex(version: &str, more: Value) -> Value {
        let mut entry = json!({ "id": "codex-cli", "name": "Codex", "service": "codex", "state": "signedIn", "actions": [{ "id": "update" }],
            "metadata": { "version": version, "latestVersion": "0.180.0", "outdated": version != "0.180.0" } });
        entry["metadata"].as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        entry
    }

    #[test]
    fn an_agent_with_a_newer_version_has_one_row_for_all_its_computers_where_its_updated_by_hand() {
        let (here, there) = ([codex("0.179.0", json!({}))], [codex("0.179.0", json!({}))]);
        let mut computers = three();
        computers[0].agents = Some(&here[..]);
        computers[1].agents = Some(&there[..]);
        let rows = drawn(&computers, &Chosen::default());
        assert_eq!(said(&rows)[1], says("Codex 0.180.0 is out", "You have 0.179.0 on this Mac and devbox."));
        assert_eq!(buttons(&rows[1]), ["Update"]);
        assert_eq!(rows[1]["value"]["on"], json!([{ "computer": "here", "account": "codex-cli" }, { "computer": "devbox", "account": "codex-cli" }]));
        for by_itself in [AgentUpdates::Itself, AgentUpdates::Early] {
            assert_eq!(drawn(&computers, &Chosen { agents: by_itself, ..Chosen::default() }).len(), 1);
        }
    }

    #[test]
    fn an_agent_thats_updating_couldnt_or_isnt_kuvos_to_update_says_so() {
        let mut computers = three();
        let row = |computers: &[Computer], agents| drawn(computers, &Chosen { agents, ..Chosen::default() })[1].clone();
        let here = [codex("0.178.0", json!({ "programUpdate": { "state": "updating" } }))];
        let there = [codex("0.179.0", json!({}))];
        (computers[0].agents, computers[1].agents) = (Some(&here[..]), Some(&there[..]));
        let updating = row(&computers, AgentUpdates::Asks);
        assert_eq!((&updating["busy"], &updating["line"]), (&json!("Updating…"), &json!("You have 0.178.0 on this Mac and 0.179.0 on devbox.")));
        assert!(buttons(&updating).is_empty());

        let there = [codex("0.179.0", json!({ "programUpdate": { "state": "failed", "reason": "npm couldn’t write its folder", "message": "npm ERR! secret" } }))];
        (computers[0].agents, computers[1].agents) = (None, Some(&there[..]));
        let failed = row(&computers, AgentUpdates::Itself);
        assert_eq!((&failed["title"], &failed["line"]), (&json!("Codex couldn’t update on devbox"), &json!("npm couldn’t write its folder.")));
        assert_eq!(buttons(&failed), ["Try Again"]);
        assert_eq!(failed["value"]["on"].as_array().unwrap().len(), 1);

        let mut own = codex("0.179.0", json!({}));
        own["actions"] = json!([]);
        let there = [own];
        (computers[0].agents, computers[1].agents) = (None, Some(&there[..]));
        // (Also where they update by themselves: this one doesn't.)
        let kuvos = [codex("0.179.0", json!({}))];
        computers[0].agents = Some(&kuvos[..]);
        for by_itself in [AgentUpdates::Itself, AgentUpdates::Early] {
            let own = row(&computers, by_itself);
            assert_eq!(own["line"], "You have 0.179.0 on devbox. Update it the way you installed it.");
            assert!(buttons(&own).is_empty());
        }
        computers[0].agents = None;
        let own = row(&computers, AgentUpdates::Asks);
        assert_eq!(own["line"], "You have 0.179.0 on devbox. Update it the way you installed it.");
        assert!(buttons(&own).is_empty());
    }

    #[test]
    fn agents_that_begin_to_update_by_themselves_for_the_setups_choice_are_told_of() {
        let computers = three();
        let line = |agents, before| page(&computers, &Chosen { agents, agents_before: Some(before), ..Chosen::default() })["groups"][1]["rows"][1]["line"].clone();
        assert_eq!(line(AgentUpdates::Itself, AgentUpdates::Asks), "Agents on this Mac now update by themselves, as on your other computers. Before, they waited for you.");
        assert_eq!(line(AgentUpdates::Asks, AgentUpdates::Early), "Agents on this Mac now wait for you, as on your other computers. Before, they updated by themselves.");
        assert!(line(AgentUpdates::Asks, AgentUpdates::Asks).is_null());
    }

    #[test]
    fn versions_are_told_apart_by_their_numbers() {
        assert!(by_numbers("0.180.0", "0.99.9").is_gt());
        assert!(by_numbers("2025.9.1", "2025.10.1").is_lt());
    }
}
