//! A file Kuvo keeps on a computer that can't be read any more: said once, on one card in place of
//! all that's read from it, in plain words, with what helps. (What's wrong in it, as the one who
//! reads files says it, is in the log.)
use serde_json::{Value, json};

/// The settings file's card, by id: the same on every page read from it.
pub const SETTINGS: &str = "settings-unread";
/// Reads the page again (the client does; nothing changes).
pub const AGAIN: &str = "read-again";
/// Starts over with an empty file, once the person said yes.
pub const OVER: &str = "start-over";

pub struct Damaged<'a> {
    pub id: &'a str,
    /// What can't be read, as a sentence.
    pub title: String,
    /// What happens until it can.
    pub until: &'a str,
    /// Where it is, as a person writes it.
    pub file: &'a str,
    /// Its address, for the app on the computer itself. None: it's only named.
    pub opens: Option<String>,
    /// The button that starts over, where that helps.
    pub over: Option<Value>,
}

/// What a person has to know before starting over with the settings of a computer.
#[derive(Clone, Copy, Debug)]
pub struct Over {
    /// Whether there's a second copy of what's chosen here.
    pub back: bool,
    /// Whether there are other computers.
    pub others: bool,
    /// Whether nothing else says if they may start work here.
    pub work: bool,
    /// Whether Kuvo keeps it awake.
    pub mac: bool,
    /// Whether sessions start in Full Access again, as chosen.
    pub full: bool,
    /// Whether nothing at all can be read, also not who confirmed what.
    pub all: bool,
}

impl Over {
    /// Its button, for the computer called `computer` in a sentence.
    pub(super) fn button(self, computer: &str) -> Value {
        let work = if self.work { "whether your other computers may start work here, " } else { "" };
        let mut says = vec![if self.back {
            let full = if self.full { "" } else { "Full Access, " };
            format!("What’s kept on {computer} alone goes back to how it was at first: {full}rules that hold only here, {work}its projects folder and the services connected on it.")
        } else {
            let awake = if self.mac { "staying awake, " } else { "" };
            format!("Everything you chose in Settings on {computer} goes back to how it was at first: models, permission rules, how sessions start, Full Access, pins, {work}{awake}your projects folder and the services you connected.")
        }];
        if self.back {
            let what = if self.others { "What’s the same on all your computers comes back" } else { "What Kuvo has a second copy of comes back" };
            says.push(format!("{what}: models, permission rules, how sessions start, pins, the browser’s settings, and how agents and Kuvo update."));
        }
        says.push("Your sessions, bots, accounts and Vault stay as they are.".into());
        says.push("The file that can’t be read is kept beside the new one.".into());
        json!({ "id": OVER, "title": "Start Over…", "style": "destructive", "busyWords": "Starting over…", "confirm": { "title": format!("Start over with the settings on {computer}?"), "body": says.join("\n\n"), "button": "Start Over" } })
    }
}

/// The settings file, on the computer called `computer` in a sentence ("this Mac").
pub fn settings<'a>(computer: &str, file: &'a str, opens: Option<String>, over: Option<Over>) -> Damaged<'a> {
    let until = match over {
        None => "New sessions can’t start until the file is put right.",
        Some(Over { all: true, .. }) => "Until you start over, new sessions can’t start and Full Access is off here.",
        Some(_) => "New sessions can’t start until you start over.",
    };
    Damaged { id: SETTINGS, title: format!("The settings kept on {computer} can’t be read"), until, file, opens, over: over.map(|over| over.button(computer)) }
}

pub fn card(damaged: &Damaged) -> Value {
    let show = damaged.opens.as_ref().map(|opens| json!({ "id": "show-file", "title": "Show File", "opens": opens }));
    let again = json!({ "id": AGAIN, "title": "Try Again" });
    let actions: Vec<Value> = match &damaged.over {
        Some(over) => [Some(over.clone()), Some(again), show].into_iter().flatten().collect(),
        None => show.into_iter().chain([again]).collect(),
    };
    let line = if damaged.opens.is_some() { damaged.until.to_owned() } else { format!("{} It’s {}.", damaged.until, damaged.file) };
    let mut card = super::untitled(damaged.id, vec![json!({ "id": damaged.id, "title": damaged.title, "line": line, "kind": "actions", "tone": "warning", "actions": actions })]);
    card["apart"] = json!(true);
    card
}

/// The Vault's card, by id.
pub const VAULT: &str = "vault-damaged";
/// Rebuilds it, once the person said yes.
pub const REBUILD: &str = "rebuild";

/// The person's other computers, as what comes back from them says it.
#[derive(Clone, Debug, Default)]
pub struct Others {
    pub names: Vec<String>,
    /// Whether one of them answers now.
    pub on: bool,
}

impl Others {
    /// The one there is by its name, or all of them.
    fn named(&self) -> &str {
        match self.names.as_slice() {
            [one] if !one.is_empty() => one,
            _ => "your other computers",
        }
    }
}

/// What can be done about a damaged Vault, from where its page is read.
#[derive(Clone, Debug)]
pub enum Rebuild {
    /// Here and now: how many items stay unavailable, and how many come back from the others.
    Here { gone: usize, back: usize, others: Others },
    /// On its own computer: this page is read from another one.
    There,
    /// Once the others have sent the list it's rebuilt from.
    Waits(Others),
    /// Once Kuvo's update there is finished.
    Updating,
    /// Not known just now.
    Unchecked,
    /// Never: no list of its items is left.
    Never,
}

/// The Vault's card, for the computer called `computer` in a sentence ("this Mac").
pub fn vault(computer: &str, rebuild: &Rebuild) -> Value {
    let line = match rebuild {
        Rebuild::Here { .. } => "Agents can’t use it until it’s rebuilt. Nothing was deleted.".to_owned(),
        Rebuild::There => format!("Nothing was deleted. To rebuild it, open Kuvo on {computer} and go to Settings › Vault."),
        Rebuild::Waits(others) if others.on => format!("Nothing was deleted. Kuvo can rebuild it once {} sent the list of your items. Try again in a moment.", if others.names.len() == 1 { format!("{} has", others.named()) } else { format!("{} have", others.named()) }),
        Rebuild::Waits(others) => format!("Nothing was deleted. Turn on {}, so Kuvo can rebuild it.", others.named()),
        Rebuild::Updating => "Nothing was deleted. Kuvo can rebuild it once its update is finished.".to_owned(),
        Rebuild::Unchecked => "Nothing was deleted. Kuvo couldn’t check just now whether it can be rebuilt.".to_owned(),
        Rebuild::Never => "Nothing was deleted, but Kuvo can’t rebuild it: no other computer has a list of your items.".to_owned(),
    };
    let actions = match rebuild {
        Rebuild::Here { gone, back, others } => vec![json!({ "id": REBUILD, "title": "Rebuild…", "style": "primary", "busyWords": "Rebuilding…",
            "confirm": { "title": format!("Rebuild the Vault on {computer}?"), "body": rebuilds(*gone, *back, others), "button": "Rebuild" } })],
        Rebuild::Never => Vec::new(),
        _ => vec![json!({ "id": AGAIN, "title": "Try Again" })],
    };
    let mut card = super::untitled(VAULT, vec![json!({ "id": VAULT, "title": format!("The Vault on {computer} is damaged"), "line": line, "kind": "actions", "tone": "warning", "actions": actions })]);
    card["apart"] = json!(true);
    card
}

/// What rebuilding comes to, said before it's done.
fn rebuilds(gone: usize, back: usize, others: &Others) -> String {
    let does = "Kuvo will set the damaged file aside and rebuild your Vault";
    let items = |count: usize| if count == 1 { "1 item".to_owned() } else { format!("{count} items") };
    if back == 0 {
        return match gone {
            0 => format!("{does}. All your items will be available."),
            _ => format!("{does}, leaving {} unavailable here.", items(gone)),
        };
    }
    let (comes, named) = (if back == 1 { "comes" } else { "come" }, others.named());
    let comes = if others.on {
        format!("{} {comes} back from {named}", items(back))
    } else {
        let is = if others.names.len() == 1 { "is" } else { "are" };
        format!("{} {comes} back once {named} {is} on", items(back))
    };
    match gone {
        0 => format!("{does}. {comes}."),
        1 => format!("{does}. {comes}. 1 item stays unavailable here."),
        _ => format!("{does}. {comes}. {} stay unavailable here.", items(gone)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(names: &[&str], on: bool, gone: usize, back: usize) -> String {
        let others = Others { names: names.iter().map(|name| (*name).to_owned()).collect(), on };
        let card = vault("this Mac", &Rebuild::Here { gone, back, others });
        card["rows"][0]["actions"][0]["confirm"]["body"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_vault_rebuild_says_what_comes_back_and_what_stays_unavailable() {
        let does = "Kuvo will set the damaged file aside and rebuild your Vault";
        assert_eq!(said(&[], false, 0, 0), format!("{does}. All your items will be available."));
        assert_eq!(said(&[], false, 1, 0), format!("{does}, leaving 1 item unavailable here."));
        assert_eq!(said(&[], false, 2, 0), format!("{does}, leaving 2 items unavailable here."));
        assert_eq!(said(&["Studio"], true, 0, 1), format!("{does}. 1 item comes back from Studio."));
        assert_eq!(said(&["Studio"], false, 0, 3), format!("{does}. 3 items come back once Studio is on."));
        assert_eq!(said(&["Studio", "Desk"], false, 1, 3), format!("{does}. 3 items come back once your other computers are on. 1 item stays unavailable here."));
        assert_eq!(said(&["Studio", "Desk"], true, 2, 3), format!("{does}. 3 items come back from your other computers. 2 items stay unavailable here."));
    }

    /// Only what can be done from where it's read is offered, and the computer is named.
    #[test]
    fn a_damaged_vault_offers_only_what_can_be_done_from_here() {
        let row = |computer, rebuild| vault(computer, &rebuild)["rows"][0].clone();
        let offers = |row: &Value| row["actions"].as_array().unwrap().iter().map(|action| action["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let there = row("Studio", Rebuild::There);
        assert_eq!(there["title"], "The Vault on Studio is damaged");
        assert_eq!(offers(&there), [AGAIN]);
        assert!(offers(&row("this Mac", Rebuild::Never)).is_empty());
        let away = Others { names: vec!["Studio".into()], on: false };
        assert_eq!(row("this Mac", Rebuild::Waits(away))["line"], "Nothing was deleted. Turn on Studio, so Kuvo can rebuild it.");
    }
}
