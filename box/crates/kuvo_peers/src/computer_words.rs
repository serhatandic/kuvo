//! What the Computers page says of your computers (`kuvo/computers`), so a client draws it as it
//! is: where the setup's update stands, how each computer stands at its row's right and under its
//! name, what's said of one whose Kuvo is older, and which can be made the main computer. Words
//! only: what a handover needs is still checked when it's asked (`kuvo/setup/handover`).

use std::collections::BTreeMap;

use kuvo_protocol::{display_words::listed, routes::types::{
    GetKuvoComputersAddStatus200TriesItemComputer as Named,
    GetKuvoComputersStatus200ComputersItem as Row,
    GetKuvoComputersStatus200ComputersItemCompatibility as Compatibility,
    GetKuvoComputersStatus200ComputersItemCompatibilityObjectState as Older,
    GetKuvoComputersStatus200ComputersItemNotice as Notice,
    GetKuvoComputersStatus200ComputersItemReach as Reach,
    GetKuvoComputersStatus200ComputersItemSandboxState as RentalState,
    GetKuvoComputersStatus200ComputersItemSystemType as System,
    GetKuvoComputersStatus200SetupUpdate as SetupUpdate,
    GetKuvoComputersStatus200SetupUpdateState as Update,
    PostKuvoUpdateRetryStatus202 as FleetRow,
    PostKuvoUpdateRetryStatus202ObjectState as Step,
    PostKuvoUpdateRetryStatus202UpToDateLineTone as LineTone,
}, update_menu::{self, Looked, Updater}};
use kuvo_protocol::json::Nullable;
use serde_json::{Value, json};

use crate::{directory::UpdateFacts, manage::SetupFacts, reach::Millis};

/// A feature the named computer cannot take yet.
pub fn needs_newer_kuvo(name: &str, action: &str) -> String {
    format!("{name} needs a newer Kuvo Code to {action}. It updates by itself: try again once it has.")
}

const HANDOVER: &str = "setup.handover";
const GETTING_READY: &str = "Getting ready…";
/// A rented computer getting ready for longer than it ever should (the service says when): it's
/// still being made.
const SLOW: &str = "Taking longer than expected…";
/// A rented computer that couldn't be made: the service stopped trying and told Kuvo.
const NOT_MADE: &str = "Couldn’t be made";

/// How a computer that isn't up to date stands, in the update menu's words and by the same rule:
/// from its row and what its updater said of itself. None for one that's up to date or away. What a
/// computer from before said nothing of isn't guessed.
pub(crate) fn update_stands(row: &mut FleetRow, facts: Option<&UpdateFacts>, name: &str, now: Millis) -> Option<update_menu::Status> {
    let updater = facts.and_then(|facts| facts.updater.as_ref());
    let (current, target, step, problem) = match &*row {
        FleetRow::UpToDate(_) => return None,
        FleetRow::Object(row) => (&row.current, &row.target, Some(match row.state {
            Step::Ready => "ready",
            Step::GettingReady => "getting-ready",
            Step::Off => return None,
        }), None),
        FleetRow::Updating(row) => (&row.current, &row.target, Some("switching"), None),
        FleetRow::Behind(row) => (&row.current, &row.target, None, None),
        FleetRow::Cannot(row) => (&row.current, &row.target, None, Some(row.reason.as_str())),
        FleetRow::Failed(row) => (&row.current, &row.target, None, Some(row.reason.as_str())),
    };
    let Nullable::Value(version) = current else {
        return Some(update_menu::Status::unconfirmed(name));
    };
    if update_menu::covers(version, target) && step.is_none() {
        return Some(if problem == Some(update_menu::DIFFERENT_BUILD) {
            update_menu::Status::different_build(version)
        } else {
            update_menu::Status::features_unconfirmed(name, version)
        });
    }
    let fill = match &*row {
        FleetRow::Object(row) => row.fill.as_ref().and_then(serde_json::Number::as_f64),
        _ => None,
    };
    // (What it prepared or found itself, which can be another release than this computer's list has.)
    let own = facts.and_then(|facts| [&facts.switching, &facts.staged].into_iter().flatten().map(|release| release.version.as_str()).next())
        .or_else(|| updater?.release.as_deref());
    let status = Updater {
        release: Some(own.filter(|_| problem.is_none()).unwrap_or(target)),
        step,
        fill: fill.map(|fill| fill as f32),
        problem,
        went_back: false,
        looked: updater.and_then(|updater| Looked::read(updater.check.as_deref()?)),
        looked_at: updater.and_then(|updater| updater.checked_at).map(|at| at as f64),
        look_problem: updater.and_then(|updater| updater.problem.as_deref()),
    }.status(name, version, now as f64);
    if let FleetRow::Behind(row) = row {
        row.reason.clone_from(&status.detail);
        if let Some(line) = &mut row.line {
            line.words.clone_from(&status.label);
            line.brief = Some(status.label.clone());
        }
    }
    Some(status)
}

/// Says it all, once everything else of the list is known (a rented computer's standing and how
/// long ago each was heard from change what a row says). `here`: this computer's name.
pub(crate) fn say(rows: &mut [Row], joining: &mut [Row], update: &mut SetupUpdate, updates: &BTreeMap<String, update_menu::Status>, setup: Option<&SetupFacts>, here: &str) {
    if let Some((title, words)) = update_words(update, here) {
        update.title = Some(title);
        update.words = Some(words);
    }
    let hands_over = rows.iter().any(|row| row.here.is_some() && answers(row, HANDOVER));
    for row in rows.iter_mut().chain(joining) {
        let status = status(row, behind(row, update), updates.get(&row.key));
        row.status = Some(serde_json::from_value(status).expect("a row's status fits the route"));
        row.line = Some(line(row));
        row.compatibility_notice = older_notice(row);
        row.make_main = (hands_over && setup.is_some_and(|setup| can_lead(row, setup)))
            .then(|| serde_json::from_value(json!({ "label": "Make Main" })).expect("an action's label fits the route"));
    }
}

/// Where the setup's one update stands: its title, and what's said under it (empty where the title
/// says it all). None where there's nothing to say.
fn update_words(update: &SetupUpdate, here: &str) -> Option<(String, String)> {
    let kuvo = update.version.as_deref().map_or_else(|| "Kuvo".to_owned(), |version| format!("Kuvo {version}"));
    let behind: Vec<&Named> = update.behind.iter().filter(|behind| !lists(&update.away, &behind.key)).collect();
    let away: Vec<&Named> = update.away.iter().collect();
    let (title, lead) = match update.state {
        Update::Ready => (format!("{kuvo} is ready"), Some("Every computer updates together.")),
        Update::Updating => (format!("Updating to {kuvo}…"), Some("Every computer updates together.")),
        Update::NeedsAttention => (format!("{kuvo} needs attention"), None),
        Update::UpToDate if behind.is_empty() => (format!("{kuvo} is up to date"), None),
        Update::UpToDate | Update::Unknown if behind.is_empty() => return None,
        Update::UpToDate | Update::Unknown => (kuvo, None),
    };
    // (Why it stands so, where that's known: said alone.)
    if let Some(reason) = update.reason.as_ref().filter(|reason| !reason.trim().is_empty()) {
        return Some((title, reason.clone()));
    }
    let mut words: Vec<String> = lead.into_iter().map(str::to_owned).collect();
    if !behind.is_empty() {
        let (names, one) = (names(&behind, here), behind.len() == 1);
        words.push(if update.state == Update::NeedsAttention {
            format!("{names} couldn’t update. Open {} to see why.", if one { "it" } else { "them" })
        } else {
            format!("{names} {} still on an older version.", if one { "is" } else { "are" })
        });
    }
    let pending = matches!(update.state, Update::Ready | Update::Updating | Update::NeedsAttention);
    if pending && !away.is_empty() {
        let names = names(&away, here);
        words.push(if away.len() == 1 {
            format!("{names} can’t be reached and updates when it’s back.")
        } else {
            format!("{names} can’t be reached and update when they’re back.")
        });
    }
    Some((title, words.join(" ")))
}

/// Computers named in a sentence: "lab", "lab and studio-mini", "lab, ci and studio-mini".
fn names(named: &[&Named], here: &str) -> String {
    let names: Vec<&str> = named.iter().map(|computer| if computer.name.is_empty() { here } else { computer.name.as_str() }).collect();
    listed(&names)
}

fn lists(named: &[Named], key: &str) -> bool {
    named.iter().any(|computer| computer.key == key)
}

fn answers(row: &Row, feature: &str) -> bool {
    row.features.as_ref().is_some_and(|features| features.iter().any(|has| has == feature))
}

/// Whether its Kuvo is behind the others': the setup's update names it, or its own update can't go
/// on by itself.
fn behind(row: &Row, update: &SetupUpdate) -> bool {
    let named = lists(&update.behind, &row.key) && !lists(&update.away, &row.key);
    let reached = row.here.is_some() || row.reach == Reach::Connected;
    named || (reached && row.fleet_update.as_ref().is_some_and(stuck))
}

/// It can be tried again, or says why it can't update.
fn stuck(update: &FleetRow) -> bool {
    let (can_retry, line) = match update {
        FleetRow::UpToDate(row) => (row.can_retry, &row.line),
        FleetRow::Object(row) => (row.can_retry, &row.line),
        FleetRow::Cannot(row) => (row.can_retry, &row.line),
        FleetRow::Behind(row) => (row.can_retry, &row.line),
        FleetRow::Updating(row) => (row.can_retry, &row.line),
        FleetRow::Failed(row) => (row.can_retry, &row.line),
    };
    line.as_ref().is_some_and(|line| can_retry || matches!(line.tone, LineTone::Warning | LineTone::Blocked))
}

/// How a computer stands at its row's right: a rented one's own state first, then reaching it, its
/// update in the update menu's words, and what's at work. `tone`: `quiet` (nothing to say: no
/// words), `busy` (under way, with a spinner), `away` (not answering: left out beside its `kuvo/computers/stale` line) or `plain`.
fn status(row: &Row, behind: bool, update: Option<&update_menu::Status>) -> Value {
    let said = |tone: &str, words: &str| json!({ "tone": tone, "words": words });
    let quiet = || json!({ "tone": "quiet" });
    if row.joining.is_some() {
        return said("busy", GETTING_READY);
    }
    if let Some(rental) = &row.sandbox {
        match rental.state {
            RentalState::Starting => return said("busy", if slow(rental) { SLOW } else { GETTING_READY }),
            RentalState::Failed => return said("plain", NOT_MADE),
            RentalState::RenewalFailed => return said("plain", "Payment didn’t go through"),
            RentalState::Paused => return said("plain", "Paused"),
            RentalState::Ready | RentalState::Live | RentalState::Ended => {}
        }
        // (On standby it's available, waking when used; ended, its own line says how it stands.)
        if rental.standby.is_some() || rental.line.is_some() {
            return quiet();
        }
    }
    if row.here.is_none() {
        match row.reach {
            Reach::Away => return said("away", &row.title),
            Reach::Connecting => return said("plain", row.reach_titles.get("connecting").map_or("Connecting…", String::as_str)),
            Reach::Connected => {}
        }
    }
    if behind || older(row) == Some(Older::Held) {
        return match update {
            Some(update) => said(if update.under_way() { "busy" } else { "plain" }, update.brief()),
            None => said("plain", "Not up to date"),
        };
    }
    match row.working.as_ref().and_then(serde_json::Number::as_u64) {
        Some(working) if working > 0 => said("plain", &format!("{working} at work")),
        _ => quiet(),
    }
}

/// A computer's one line under its name on its page.
fn line(row: &Row) -> String {
    if let Some(rental) = &row.sandbox {
        match rental.state {
            RentalState::Starting => return if slow(rental) { SLOW } else { GETTING_READY }.into(),
            RentalState::Failed if rental.refunded == Some(true) => return format!("{NOT_MADE} · Your payment was refunded"),
            RentalState::Failed => return format!("{NOT_MADE} · Kuvo has been told"),
            _ => {}
        }
        // (Once its plan ended its banner says it: only the banner's heading, its last days.)
        if let Some(banner) = &rental.banner {
            return banner.heading.clone().unwrap_or_default();
        }
        if let Some(line) = &rental.line {
            return line.words.clone();
        }
        if let Some(standby) = &rental.standby {
            return standby.words.clone();
        }
    }
    if row.here.is_some() {
        let kind = match row.system_type {
            Some(System::Mac) => "Mac",
            Some(System::Windows) => "PC",
            _ => "computer",
        };
        return format!("Connected · the {kind} you’re on");
    }
    match (&row.reach, &row.last_seen_words) {
        (Reach::Away, Some(seen)) => format!("{} · last seen {seen}", row.title),
        _ => row.title.clone(),
    }
}

/// Getting ready for longer than setup ever takes, as the service says (a service before it never does).
fn slow(rental: &kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemSandbox) -> bool {
    rental.slow == Some(true)
}

fn older(row: &Row) -> Option<Older> {
    match row.compatibility.as_ref()? {
        Compatibility::Object(older) => Some(older.state),
        Compatibility::Open(_) => None,
    }
}

/// What's said of a computer whose Kuvo is older than the app: held, it waits for its update; only
/// behind, it's used as it is.
fn older_notice(row: &Row) -> Option<Notice> {
    let older = older(row)?;
    let (name, there) = if row.name.is_empty() { ("This computer", "this computer") } else { (row.name.as_str(), row.name.as_str()) };
    let detail = match older {
        Older::Behind => "It works here as it is. What’s new in this app shows there once it’s updated.".to_owned(),
        Older::Held if row.here.is_some() => "It can’t be used here until it’s updated.".to_owned(),
        Older::Held => format!("Kuvo on {there} needs an update before it can be used here."),
    };
    Some(Notice { title: format!("{name}’s Kuvo is older than this app"), detail })
}

/// Whether Make Main is offered on it: another settled member of the setup than its main computer,
/// reached now, whose Kuvo said it takes a handover. What a member only says to the main as it
/// confirms one (that it has the setup's current Marketplace list) isn't known here, and could
/// change before it's asked: the handover checks it, and says so where it's refused.
fn can_lead(row: &Row, setup: &SetupFacts) -> bool {
    !row.key.is_empty()
        && row.key != setup.primary
        && setup.boxes.len() > 1
        && setup.boxes.iter().any(|member| member.key == row.key && member.signed && !member.provisional)
        && (row.here.is_some() || row.reach == Reach::Connected)
        && answers(row, HANDOVER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manage::Candidate;

    fn row(key: &str, more: Value) -> Row {
        let mut row = json!({
            "key": key, "name": key, "kind": "machine", "title": "Connected", "reach": "connected",
            "reachTitles": { "connecting": "Connecting…", "away": "Offline" },
            "limits": [], "limitServices": [], "actions": [], "features": [HANDOVER],
        });
        let row = row.as_object_mut().unwrap();
        row.extend(more.as_object().unwrap().clone());
        // (`null`: not said.)
        row.retain(|_, value| !value.is_null());
        serde_json::from_value(json!(row)).expect("a row as the route has it")
    }

    fn rented(key: &str, state: &str, more: Value) -> Row {
        let mut sandbox = json!({ "id": "sb_1", "plan": "pro", "billing": "monthly", "state": state, "computerKey": key, "pendingPlan": null,
            "pendingBilling": null, "overCapacity": false, "subscriptionId": "sub_1", "renews": null, "status": "active" });
        sandbox.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        row(key, json!({ "sandbox": sandbox }))
    }

    fn update(state: &str, more: Value) -> SetupUpdate {
        let mut update = json!({ "state": state, "version": "0.9.0", "away": [], "behind": [] });
        update.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(update).expect("an update as the route has it")
    }

    fn named(names: &[&str]) -> Value {
        names.iter().map(|name| json!({ "key": name, "name": name })).collect()
    }

    fn setup(members: &[&str]) -> SetupFacts {
        SetupFacts {
            primary: "studio".into(),
            boxes: members.iter().map(|key| Candidate { key: (*key).into(), name: (*key).into(), machine: true, signed: true, provisional: false }).collect(),
            ..SetupFacts::default()
        }
    }

    /// The rows as a client reads them.
    fn said(mut rows: Vec<Row>, mut update: SetupUpdate, setup: Option<&SetupFacts>) -> Value {
        say(&mut rows, &mut [], &mut update, &BTreeMap::new(), setup, "studio");
        serde_json::to_value(rows).unwrap()
    }

    fn led(rows: Vec<Row>, setup: Option<&SetupFacts>) -> Vec<String> {
        said(rows, update("up-to-date", json!({})), setup).as_array().unwrap().iter()
            .filter(|row| row["makeMain"]["label"] == "Make Main")
            .map(|row| row["key"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn only_a_member_thats_reached_and_takes_a_handover_can_be_made_main() {
        let everyone = ["studio", "lab", "old", "unheard", "off", "joining"];
        let rows = |here: Value| vec![
            row("studio", here),
            row("lab", json!({})),
            // An older version that doesn't answer a handover, and one that hasn't said what it has.
            row("old", json!({ "features": ["setup"] })),
            row("unheard", json!({ "features": null })),
            row("off", json!({ "reach": "away", "title": "Offline" })),
            row("joining", json!({ "reach": "connecting", "title": "Connecting" })),
            row("stranger", json!({})),
        ];
        let here = || json!({ "here": true });
        assert_eq!(led(rows(here()), Some(&setup(&everyone))), ["lab"], "never the main, an older, unheard, away or joining one, or one that isn't a member");
        // A member still being brought in, or with no key to sign the setup with: the handover
        // would refuse it whatever it answers.
        for unsettled in [|member: &mut Candidate| member.provisional = true, |member: &mut Candidate| member.signed = false] {
            let mut setup = setup(&everyone);
            unsettled(&mut setup.boxes[1]);
            assert!(led(rows(here()), Some(&setup)).is_empty());
        }
        // Asked of a member, it can take the role itself.
        let from_lab = vec![row("lab", here()), row("studio", json!({}))];
        assert_eq!(led(from_lab, Some(&setup(&["studio", "lab"]))), ["lab"]);
        // No setup, nobody else in it, or a version here that doesn't hand over: no one.
        assert!(led(rows(here()), None).is_empty());
        assert!(led(rows(here()), Some(&setup(&["studio"]))).is_empty());
        assert!(led(rows(json!({ "here": true, "features": ["setup"] })), Some(&setup(&everyone))).is_empty());
    }

    #[test]
    fn the_update_says_where_it_stands_and_names_the_computers_behind_and_away() {
        let words = |state, more| update_words(&update(state, more), "studio");
        let both = |title: &str, words: &str| Some((title.to_owned(), words.to_owned()));
        assert_eq!(words("up-to-date", json!({})), both("Kuvo 0.9.0 is up to date", ""));
        assert_eq!(words("unknown", json!({})), None);
        assert_eq!(words("unknown", json!({ "behind": named(&["lab"]) })), both("Kuvo 0.9.0", "lab is still on an older version."));
        assert_eq!(words("ready", json!({ "behind": named(&["lab", "ci"]), "away": named(&["mini"]) })),
            both("Kuvo 0.9.0 is ready", "Every computer updates together. lab and ci are still on an older version. mini can’t be reached and updates when it’s back."));
        assert_eq!(words("needs-attention", json!({ "behind": named(&["lab"]), "away": named(&["a", "b", "c"]) })),
            both("Kuvo 0.9.0 needs attention", "lab couldn’t update. Open it to see why. a, b and c can’t be reached and update when they’re back."));
        // One that's both is only away; once the rest are up to date, nothing more is said of it.
        assert_eq!(words("up-to-date", json!({ "behind": named(&["mini"]), "away": named(&["mini"]) })), both("Kuvo 0.9.0 is up to date", ""));
        // Why it stands so is said alone.
        assert_eq!(words("updating", json!({ "reason": "Waiting for lab.", "behind": named(&["lab"]) })), both("Updating to Kuvo 0.9.0…", "Waiting for lab."));
    }

    #[test]
    fn each_row_says_how_its_computer_stands() {
        let stuck = json!({ "current": "0.8.0", "target": "0.9.0", "canRetry": true, "state": "cannot", "reason": "No room.", "fixable": true, "line": { "words": "No room.", "tone": "warning" } });
        let rows = vec![
            row("studio", json!({ "here": true, "systemType": "mac", "working": 2 })),
            // (Another computer is never the one you're on, whatever it runs.)
            row("lab", json!({ "systemType": "windows", "working": 0 })),
            row("off", json!({ "reach": "away", "title": "Offline", "lastSeenWords": "3h ago", "working": 4, "fleetUpdate": stuck })),
            row("joining", json!({ "reach": "connecting", "title": "Connecting" })),
            row("late", json!({ "working": 1 })),
            row("stuck", json!({ "fleetUpdate": stuck })),
            row("held", json!({ "compatibility": { "state": "held", "missing": ["setup"] } })),
            row("behind", json!({ "compatibility": { "state": "behind", "missing": ["new"] } })),
        ];
        let rows = said(rows, update("ready", json!({ "behind": named(&["late", "off"]), "away": named(&["off"]) })), None);
        let stands: Vec<_> = rows.as_array().unwrap().iter()
            .map(|row| (row["status"]["tone"].as_str().unwrap(), row["status"]["words"].as_str().unwrap_or(""), row["line"].as_str().unwrap()))
            .collect();
        assert_eq!(stands, [
            ("plain", "2 at work", "Connected · the Mac you’re on"),
            ("quiet", "", "Connected"),
            ("away", "Offline", "Offline · last seen 3h ago"),
            ("plain", "Connecting…", "Connecting"),
            ("plain", "Not up to date", "Connected"),
            ("plain", "Not up to date", "Connected"),
            ("plain", "Not up to date", "Connected"),
            ("quiet", "", "Connected"),
        ]);
        assert_eq!(rows[6]["compatibilityNotice"], json!({ "title": "held’s Kuvo is older than this app", "detail": "Kuvo on held needs an update before it can be used here." }));
        assert_eq!(rows[7]["compatibilityNotice"]["detail"], "It works here as it is. What’s new in this app shows there once it’s updated.");
        assert!(rows[1].get("compatibilityNotice").is_none());
    }

    #[test]
    fn a_rented_computer_says_its_own_state_first() {
        let stands = |row: Row| {
            let rows = said(vec![row], update("up-to-date", json!({})), None);
            (rows[0]["status"]["tone"].as_str().unwrap().to_owned(), rows[0]["status"]["words"].as_str().unwrap_or("").to_owned(), rows[0]["line"].as_str().unwrap().to_owned())
        };
        let is = |tone: &str, words: &str, line: &str| (tone.to_owned(), words.to_owned(), line.to_owned());
        assert_eq!(stands(rented("s", "starting", json!({}))), is("busy", "Getting ready…", "Getting ready…"));
        assert_eq!(stands(rented("s", "starting", json!({ "slow": false }))), is("busy", "Getting ready…", "Getting ready…"));
        // Longer than setup ever takes: still being made, and said so.
        assert_eq!(stands(rented("s", "starting", json!({ "slow": true }))), is("busy", "Taking longer than expected…", "Taking longer than expected…"));
        // It couldn't be made: never "Getting ready…" again, and Kuvo knows.
        assert_eq!(stands(rented("s", "failed", json!({}))), is("plain", "Couldn’t be made", "Couldn’t be made · Kuvo has been told"));
        assert_eq!(stands(rented("s", "failed", json!({ "refunded": true }))), is("plain", "Couldn’t be made", "Couldn’t be made · Your payment was refunded"));
        assert_eq!(stands(rented("s", "renewal_failed", json!({}))), is("plain", "Payment didn’t go through", "Connected"));
        assert_eq!(stands(rented("s", "ready", json!({ "standby": { "words": "Standby" } }))), is("quiet", "", "Standby"));
        assert_eq!(stands(rented("s", "ended", json!({ "line": { "words": "Deletes in 2 days", "tone": "urgent" } }))), is("quiet", "", "Deletes in 2 days"));
    }
    /// What each says of its updater decides how it stands: nothing is made up for one that says
    /// nothing, as every computer from before does.
    #[test]
    fn a_computer_thats_behind_stands_as_its_updater_says() {
        const NOW: Millis = 1_797_882_855_000;
        let fleet = |state: &str, more: Value| {
            let mut row = json!({ "current": "0.8.0-beta.100", "target": "0.8.0-beta.101", "canRetry": false, "state": state,
                "line": { "words": "", "tone": "off" } });
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            serde_json::from_value::<FleetRow>(row).expect("an update row as the route has it")
        };
        let stands = |mut update: FleetRow, says: Value| {
            let facts = serde_json::from_value::<UpdateFacts>(says).unwrap();
            let status = update_stands(&mut update, Some(&facts), "lab", NOW)?;
            let mut rows = vec![row("lab", json!({}))];
            let mut setup = self::update("updating", json!({ "behind": named(&["lab"]) }));
            say(&mut rows, &mut [], &mut setup, &BTreeMap::from([("lab".to_owned(), status.clone())]), None, "studio");
            let shown = serde_json::to_value(&rows[0]).unwrap();
            assert_eq!(shown["status"]["words"], json!(status.brief()));
            Some((status.mark, shown["status"]["tone"].as_str().unwrap().to_owned()))
        };
        use update_menu::Mark::*;
        let plain = |mark| Some((mark, "plain".to_owned()));
        let busy = |mark| Some((mark, "busy".to_owned()));
        let none = || json!({});
        for check in ["nothing-newer", "never", "found", "failed", "blocked", "one-from-later"] {
            let says = json!({ "updater": { "check": check, "checkedAt": NOW - 300_000 } });
            assert_eq!(stands(fleet("behind", none()), says), plain(Behind), "{check}");
        }
        assert_eq!(stands(fleet("behind", none()), none()), plain(Behind), "a computer from before");
        assert_eq!(stands(fleet("getting-ready", none()), json!({ "updater": { "doing": "preparing" } })), busy(Preparing));
        assert_eq!(stands(fleet("ready", none()), none()), plain(Prepared));
        assert_eq!(stands(fleet("updating", json!({ "stage": "switching" })), none()), busy(Switching));
        assert_eq!(stands(fleet("cannot", json!({ "reason": "No room.", "fixable": true })), none()), plain(Failed));
        assert_eq!(stands(fleet("behind", json!({ "current": null })), none()), plain(Away), "its version isn't known");
        assert_eq!(stands(fleet("off", none()), none()), None);
        assert_eq!(stands(fleet("up-to-date", none()), none()), None);
    }
}
