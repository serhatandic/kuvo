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
