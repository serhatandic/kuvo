//! A placement's words, as a client draws them over the conversation that works in it: a line
//! while it passes by itself, a card (`card`) where the person has something to decide or fix,
//! nothing where there's nothing to say. `working` is under way (a client draws a spinner);
//! `attention` needs the person; `done` is finished.

use serde::Serialize;

use super::model::{BringBack, BringCode, BringState, Changes, FailCode, Placement, State, WaitReason};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Quiet,
    Working,
    Attention,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Action {
    pub id: &'static str,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub tone: Tone,
    /// One sentence: what, then why after its first ": " (a card's title, then its line).
    pub words: String,
    pub short: String,
    /// The person has to decide or fix something.
    pub card: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

/// The computers a placement's words name.
#[derive(Clone, Copy, Debug)]
pub struct Names<'a> {
    /// The computer it's put on, by its name in the setup ("Mini").
    pub here: &'a str,
    /// The computer it came from, titled for whoever reads it: "This Mac", "This PC" or "This
    /// computer" when that's the reading computer itself, else its name.
    pub from: &'a str,
}

fn line(tone: Tone, words: String, short: &str, card: bool, action: Option<(&'static str, &str)>) -> Shown {
    Shown { tone, words, short: short.into(), card, action: action.map(|(id, label)| Action { id, label: label.into() }) }
}

fn files(n: u64) -> String {
    if n == 1 { "1 file".to_owned() } else { format!("{n} files") }
}

/// Files by name: two at most, then how many more.
fn named(paths: &[String]) -> String {
    match paths {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
    }
}

/// The box's own reason, as the end of a sentence: no full stop of its own.
fn reason(message: Option<&str>) -> Option<String> {
    message.map(|message| message.trim().trim_end_matches('.').to_owned()).filter(|message| !message.is_empty())
}

/// The placement's line or card. `brought_current`: its changes were already brought back, so
/// there's nothing to offer.
pub fn shown(placement: &Placement, changes: Option<&Changes>, brought_current: bool, names: Names<'_>) -> Option<Shown> {
    let Names { here, from } = names;
    let name = &placement.name;
    let percent = placement.progress.and_then(|p| Some(p.done_bytes.min(p.total_bytes?).saturating_mul(100) / p.total_bytes.filter(|t| *t > 0)?));
    Some(match placement.state {
        State::Waking | State::Checking | State::Cloning | State::Copying | State::Updating => {
            let (words, short) = match percent {
                Some(percent) => (format!("Getting {name} ready on {here}… {percent}%"), format!("{percent}%")),
                None => (format!("Getting {name} ready on {here}…"), "Getting ready…".to_owned()),
            };
            line(Tone::Working, words, &short, false, None)
        }
        State::Waiting => match placement.waiting.as_ref().map(|w| w.reason) {
            Some(WaitReason::NoKey) => line(
                Tone::Working,
                format!("Waiting for {from} to copy {name}: {here} can’t get it from its remote without an SSH key bots may use. Add one to the Vault, or open Kuvo on {from}."),
                "Needs a key",
                true,
                Some(("add_key", "Add SSH Key…")),
            ),
            _ => line(Tone::Working, format!("Waiting for {from}: {name} is copied from it once it’s back"), "Waiting…", false, None),
        },
        State::Failed => {
            let error = placement.error.as_ref();
            let why = match error.map(|e| e.code) {
                Some(FailCode::CopyFailed) if placement.reservation() => reason(error.map(|e| e.message.as_str())).unwrap_or_else(|| format!("the copy from {from} stopped")),
                Some(FailCode::CopyFailed) => format!("the copy from {from} stopped"),
                Some(FailCode::ProjectGone) => format!("{from} no longer has it"),
                _ => reason(error.map(|e| e.message.as_str())).unwrap_or_else(|| format!("{here} couldn’t clone it")),
            };
            let short = match error.map(|e| e.code) { Some(FailCode::CloneFailed) => "Clone failed", Some(FailCode::ProjectGone) => "Not found", _ => "Copy failed" };
            line(Tone::Attention, format!("Couldn’t get {name} ready on {here}: {why}."), short, true, Some(("retry", "Try Again")))
        }
        State::Cancelled => line(Tone::Attention, format!("Stopped getting {name} ready on {here}."), "Stopped", true, Some(("retry", "Try Again"))),
        State::Ready => {
            let kept_here = placement.placed.as_ref().filter(|p| !p.kept.is_empty());
            let whole = matches!(placement.behind_reason.as_deref(), Some("local_files" | "staged_files" | "open_files"));
            let kept = (whole || placement.behind_reason.as_deref() == Some("local_env")).then(|| {
                let Some(placed) = kept_here else {
                    return (format!("Local configuration files on {here} were kept."), ".env");
                };
                if whole {
                    let (listed, them) = (named(&placed.kept), if placed.kept.len() == 1 { "it" } else { "them" });
                    let why = match placement.behind_reason.as_deref() {
                        Some("open_files") => format!("another program has {listed} open. Close {them} on {here}, then try again."),
                        Some("staged_files") => format!("the update from {from} would replace what’s staged of {listed}. Commit or unstage {them} on {here}, then try again."),
                        _ => format!("the update from {from} would replace {listed}. Move or rename {them} on {here}, then try again."),
                    };
                    return (format!("{name} wasn’t updated on {here}: {why}"), "Not updated");
                }
                let words = placed.kept.iter().map(|path| {
                    if placed.env_files.contains_key(path) {
                        format!("{path} was changed on {here}, so it wasn't updated from {from}.")
                    } else {
                        format!("{path} on {here} differs from {from}, so it was kept.")
                    }
                }).collect::<Vec<_>>().join(" ");
                (words, placed.kept[0].as_str())
            });
            let Some(changes) = changes.copied().filter(|c| (c.files > 0 || c.commits > 0) && !brought_current) else {
                return kept.map(|(words, short)| line(Tone::Quiet, words, short, false, whole.then_some(("retry", "Try Again"))));
            };
            let mut words = if changes.files > 0 { format!("{here} changed {} in {name}", files(changes.files)) } else { format!("{here} has new commits in {name}") };
            if let Some((kept, _)) = kept { words.push_str(&format!(". {kept}")); }
            line(Tone::Quiet, words, "Changed", false, Some(("bring_back", &format!("Bring Changes to {from}"))))
        }
    })
}

/// Says at the end of the placement's line, or on one of its own, that `files` couldn't go back in
/// their place, and that they're in `folder`.
pub fn out_of_place(shown: &mut Option<Shown>, name: &str, folder: &str, files: &[String], names: Names<'_>) {
    let (place, kept) = if files.len() == 1 { ("its place", "It’s kept") } else { ("their place", "They’re kept") };
    let words = format!("{} couldn’t go back in {place} in {name} on {}. {kept} in {folder}.", named(files), names.here);
    match shown {
        Some(shown) => {
            if !shown.words.ends_with(['.', '…']) { shown.words.push('.'); }
            shown.words.push_str(&format!(" {words}"));
        }
        None => *shown = Some(line(Tone::Quiet, words, "File kept", false, None)),
    }
}

/// The `.env` choice, while the copy runs: none once it was made, with nothing to choose, or once
/// the placement is over.
pub fn env_shown(placement: &Placement, names: Names<'_>) -> Option<Shown> {
    let env = &placement.env;
    if env.asked || matches!(placement.state, State::Ready | State::Failed | State::Cancelled) {
        return None;
    }
    if env.found.is_empty() { return None; }
    let listed = named(&env.found);
    let (stays, them) = if env.found.len() == 1 { ("stays", "it") } else { ("stay", "them") };
    let name = &placement.name;
    Some(line(
        Tone::Quiet,
        format!("{name} has files Git doesn’t keep: {listed} {stays} on {} unless you copy {them}. Kuvo remembers this for {name}.", names.from),
        ".env files",
        true,
        Some(("copy_env", "Also copy .env files")),
    ))
}

/// Bringing a placement's changes back to the computer it came from.
pub fn bring_back_shown(bring: &BringBack, names: Names<'_>) -> Shown {
    let Names { here, from } = names;
    match bring.state {
        BringState::Fetching | BringState::Applying => line(Tone::Working, format!("Bringing the changes to {from}…"), "Bringing…", false, None),
        BringState::Done => match bring.branch.as_deref() {
            Some(branch) => line(Tone::Done, format!("Brought to {from}: on the new branch {branch}"), "Brought", false, None),
            None => line(Tone::Done, format!("Brought to {from}"), "Brought", false, None),
        },
        BringState::Failed => {
            let error = bring.error.as_ref();
            let why = match error.map(|e| e.code) {
                Some(BringCode::ComputerAway) => format!("{here} isn’t answering"),
                Some(BringCode::NotARepository) => format!("the project on {here} isn’t a Git repository"),
                _ => reason(error.map(|e| e.message.as_str())).unwrap_or_else(|| "the copy stopped".to_owned()),
            };
            let short = match error.map(|e| e.code) { Some(BringCode::ComputerAway) => "Away", _ => "Failed" };
            line(Tone::Attention, format!("Couldn’t bring the changes to {from}: {why}."), short, true, Some(("bring_back", "Try Again")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work::placements::model::{BringFailure, Env, Failure, Progress, Waiting};

    const NAMES: Names<'static> = Names { here: "Mini", from: "This Mac" };

    fn placement(state: State) -> Placement {
        serde_json::from_value(serde_json::json!({ "id": "plc_1", "from": "key_mac", "source": "/Users/sam/website", "name": "website", "state": state })).unwrap()
    }

    #[test]
    fn getting_ready_is_a_working_line_with_how_far_it_got() {
        let mut copying = placement(State::Copying);
        copying.progress = Some(Progress { done_bytes: 45, total_bytes: Some(100) });
        let said = shown(&copying, None, false, NAMES).unwrap();
        assert_eq!((said.tone, said.card, said.action), (Tone::Working, false, None));
        assert_eq!(said.words, "Getting website ready on Mini… 45%");
        copying.progress = Some(Progress { done_bytes: 45, total_bytes: None });
        assert_eq!(shown(&copying, None, false, NAMES).unwrap().words, "Getting website ready on Mini…", "no share where the whole isn't known");
    }

    #[test]
    fn waiting_for_a_key_is_a_card_with_add_ssh_key_and_waiting_for_the_mac_a_line() {
        let mut waiting = placement(State::Waiting);
        waiting.waiting = Some(Waiting { computer: "key_mac".into(), reason: WaitReason::NoKey });
        let said = shown(&waiting, None, false, NAMES).unwrap();
        assert!(said.card && said.tone == Tone::Working);
        assert_eq!(said.action.map(|a| a.id), Some("add_key"));
        waiting.waiting = Some(Waiting { computer: "key_mac".into(), reason: WaitReason::ComputerAway });
        let said = shown(&waiting, None, false, NAMES).unwrap();
        assert!(!said.card && said.action.is_none());
        assert_eq!(said.words, "Waiting for This Mac: website is copied from it once it’s back");
    }

    #[test]
    fn a_failure_is_a_card_with_try_again_saying_why() {
        let mut failed = placement(State::Failed);
        failed.error = Some(Failure { code: FailCode::CloneFailed, message: "Repository not found.".into() });
        let said = shown(&failed, None, false, NAMES).unwrap();
        assert!(said.card && said.tone == Tone::Attention);
        assert_eq!(said.action.map(|a| a.id), Some("retry"));
        assert_eq!(said.words, "Couldn’t get website ready on Mini: Repository not found.");
    }

    #[test]
    fn ready_offers_its_changes_until_they_were_brought_back() {
        let ready = placement(State::Ready);
        assert_eq!(shown(&ready, None, false, NAMES), None, "nothing to say");
        let changes = Changes { commits: 1, files: 3 };
        let said = shown(&ready, Some(&changes), false, NAMES).unwrap();
        assert_eq!(said.words, "Mini changed 3 files in website");
        assert_eq!(said.action.map(|a| (a.id, a.label)), Some(("bring_back", "Bring Changes to This Mac".to_owned())));
        assert_eq!(shown(&ready, Some(&changes), true, NAMES), None, "brought back already");
    }

    #[test]
    fn keeping_local_configuration_does_not_hide_other_changes() {
        let mut copy = placement(State::Ready);
        copy.behind_reason = Some("local_env".into());
        assert!(shown(&copy, None, false, NAMES).unwrap().action.is_none());
        let changes = Changes { files: 1, commits: 0 };
        assert_eq!(shown(&copy, Some(&changes), false, NAMES).unwrap().action.unwrap().id, "bring_back");
    }

    #[test]
    fn a_copy_that_couldnt_be_updated_names_the_files_and_offers_try_again() {
        let mut copy = placement(State::Ready);
        copy.placed = Some(crate::work::placements::model::Placed { kept: vec![".env".into()], ..Default::default() });
        for (reason, words) in [
            ("local_files", "website wasn’t updated on Mini: the update from This Mac would replace .env. Move or rename it on Mini, then try again."),
            ("staged_files", "website wasn’t updated on Mini: the update from This Mac would replace what’s staged of .env. Commit or unstage it on Mini, then try again."),
            ("open_files", "website wasn’t updated on Mini: another program has .env open. Close it on Mini, then try again."),
        ] {
            copy.behind_reason = Some(reason.into());
            let said = shown(&copy, None, false, NAMES).unwrap();
            assert_eq!((said.words.as_str(), said.action.map(|a| a.id)), (words, Some("retry")));
            let changes = Changes { files: 1, commits: 0 };
            let said = shown(&copy, Some(&changes), false, NAMES).unwrap();
            assert!(said.words.contains(words) && said.action.unwrap().id == "bring_back");
        }
    }

    #[test]
    fn a_file_that_couldnt_go_back_is_named_with_where_it_is() {
        let mut shown = None;
        out_of_place(&mut shown, "website", "~/.kuvo-code/box/kept-files/plc_1/1", &["lib.rs".into()], NAMES);
        let kept = "lib.rs couldn’t go back in its place in website on Mini. It’s kept in ~/.kuvo-code/box/kept-files/plc_1/1.";
        assert_eq!(shown.unwrap().words, kept);
        let mut shown = super::shown(&placement(State::Ready), Some(&Changes { commits: 0, files: 1 }), false, NAMES);
        out_of_place(&mut shown, "website", "/there", &["a".into(), "b".into()], NAMES);
        let said = shown.unwrap();
        assert_eq!(said.words, "Mini changed 1 file in website. a and b couldn’t go back in their place in website on Mini. They’re kept in /there.");
        assert_eq!(said.action.map(|action| action.id), Some("bring_back"));
    }

    #[test]
    fn the_env_choice_shows_only_while_it_is_to_be_made() {
        let mut copying = placement(State::Copying);
        assert_eq!(env_shown(&copying, NAMES), None, "nothing found");
        copying.env = Env { found: vec![".env".into(), ".env.local".into()], copied: false, asked: false };
        let said = env_shown(&copying, NAMES).unwrap();
        assert!(said.card);
        assert_eq!(said.words, "website has files Git doesn’t keep: .env and .env.local stay on This Mac unless you copy them. Kuvo remembers this for website.");
        assert_eq!(said.action.map(|a| a.id), Some("copy_env"));
        copying.env.asked = true;
        assert_eq!(env_shown(&copying, NAMES), None, "asked");
        copying.env.asked = false;
        copying.state = State::Ready;
        assert_eq!(env_shown(&copying, NAMES), None, "over");
    }

    #[test]
    fn a_bring_back_names_its_branch_once_done() {
        let mut bring: BringBack = serde_json::from_value(serde_json::json!({ "id": "bb_1", "state": "applying", "branch": null, "commits": 1, "files": 3, "error": null })).unwrap();
        assert_eq!(bring_back_shown(&bring, NAMES).tone, Tone::Working);
        bring.state = BringState::Done;
        bring.branch = Some("from-mini/website".into());
        let said = bring_back_shown(&bring, NAMES);
        assert_eq!((said.tone, said.card), (Tone::Done, false));
        assert_eq!(said.words, "Brought to This Mac: on the new branch from-mini/website");
        bring.state = BringState::Failed;
        bring.error = Some(BringFailure { code: BringCode::ComputerAway, message: String::new() });
        let said = bring_back_shown(&bring, NAMES);
        assert!(said.card);
        assert_eq!(said.words, "Couldn’t bring the changes to This Mac: Mini isn’t answering.");
    }
}
