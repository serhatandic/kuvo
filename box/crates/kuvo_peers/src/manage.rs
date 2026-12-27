//! What can be done with each listed computer from here: Rename, Connect, Remove and the removals
//! a client offers. The setup says who keeps the machines' records (the writer); this box's own
//! hearing says whether the writer is reachable and takes the change.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::setup_lists::View;
use kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemActionsItem as Action;

/// How long a try to reach a computer again lasts before it counts as away again.
pub const TRY_FOR: crate::reach::Millis = 20_000;

pub const MANAGE_FEATURE: &str = "computers.manage";
pub const RELAY_LEASE_FEATURE: &str = "setup.relay-lease";
pub const PRIMARY_UNLINK: &str = "Add another computer to this setup before unlinking its main computer.";

/// What the computers list takes from the setup.
#[derive(Default)]
pub struct Listing {
    pub wipe_pending: Vec<kuvo_protocol::routes::types::GetKuvoComputersStatus200WipePendingItem>,
    pub manage: ManageFacts,
    /// The computers with an SSH address saved here, by key.
    pub ssh_connections: std::collections::BTreeMap<String, SavedSsh>,

    /// Machines this box is bringing in that aren't members yet (a released one waiting to finish
    /// its update), by the name it saved them under.
    pub joining: Vec<(String, kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemJoining)>,
    pub files: FilesFacts,
}

/// Files of Work Queue items: how many, and the items they're on, as people name them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemFiles {
    pub files: usize,
    pub items: Vec<String>,
}

/// What the main computer knows of the files it hasn't got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilesFacts {
    pub elsewhere: ItemFiles,
    /// The computers that weren't removed as these may be only on them, by key.
    pub kept: std::collections::BTreeMap<String, ItemFiles>,
}

impl ItemFiles {
    /// "3 files of Work Queue items (#4 and #7) may be only on Studio."
    fn may_be_only_on(&self, name: &str) -> String {
        const NAMED: usize = 5;
        // (A queue that couldn't be read: how many isn't known.)
        if self.files == 0 {
            return format!("Files of Work Queue items may be only on {name}.");
        }
        let more = self.items.len().saturating_sub(NAMED);
        let more = (more > 0).then(|| format!("{more} more"));
        let items: Vec<_> = self.items.iter().take(NAMED).map(String::as_str).chain(more.as_deref()).collect();
        let (count, noun) = if self.files == 1 { ("A".into(), "file") } else { (self.files.to_string(), "files") };
        let of = if self.items.len() == 1 { "a Work Queue item" } else { "Work Queue items" };
        format!("{count} {noun} of {of} ({}) may be only on {name}.", kuvo_protocol::display_words::listed(&items))
    }

    /// Asks a person who's removing `name` whether to go on without them.
    pub fn asks(&self, name: &str) -> String {
        let (they, them) = if self.files == 1 { ("It", "it") } else { ("They", "them") };
        format!("{} {they} couldn’t be copied from there, and can’t be opened on your other computers once {name} is removed. Choose Remove again to go on without {them}.",
            self.may_be_only_on(name))
    }

    /// Of a computer that wasn't removed as nobody was there to ask.
    pub(crate) fn kept(&self, name: &str) -> String {
        format!("{name} wasn’t removed. {} Remove {name} again to decide.", self.may_be_only_on(name))
    }
}

/// A locally saved SSH destination, with the Windows-hosted distribution if applicable.
#[derive(Clone, Debug)]
pub struct SavedSsh {
    pub destination: String,
    pub distro: Option<String>,
}

/// What the setup knows of who keeps the machines' records, worked out once per list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManageFacts {
    pub setup: Option<SetupFacts>,
    pub writer: Writer,
    /// COMPAT(2027-03-11): The released Macs that enrolled this computer outside a setup.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub macs: usize,
    /// The machines whose records the writer keeps, by key.
    pub machines: BTreeSet<String>,
    /// This computer can be wiped from here.
    pub wipe_here: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetupFacts {
    pub primary: String,
    /// This computer is the main computer it follows.
    pub main_here: bool,
    pub managed: bool,
    pub checkpointed: bool,
    /// The accepted members, this computer among them.
    pub boxes: Vec<Candidate>,
}

/// What a sandbox rented from Kuvo advertises.
pub const RENTAL_GUEST_FEATURE: &str = "rental.guest";

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub key: String,
    pub name: String,
    pub machine: bool,
    pub signed: bool,
    pub provisional: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Writer {
    #[default]
    None,
    Here,
    Elsewhere { key: String, name: String },
}

/// A listed computer, as its row says it.
pub struct Row<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub mac: bool,
    pub here: bool,
    pub relay: bool,
    pub away: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Rename,
    Remove,
}

impl What {
    fn verb(self) -> &'static str {
        match self {
            What::Rename => "rename",
            What::Remove => "remove",
        }
    }

    fn done(self) -> &'static str {
        match self {
            What::Rename => "renamed",
            What::Remove => "removed",
        }
    }
}

pub struct Manage<'a> {
    facts: &'a ManageFacts,
    files: &'a FilesFacts,
    view: &'a View,
    here: &'a str,
    reachable: bool,
    takes: bool,
    now: crate::reach::Millis,
}

impl<'a> Manage<'a> {
    pub fn new(
        facts: &'a ManageFacts,
        files: &'a FilesFacts,
        view: &'a View,
        here: &'a str,
        now: crate::reach::Millis,
    ) -> Self {
        let (reachable, takes) = match &facts.writer {
            Writer::None => (false, false),
            Writer::Here => (true, true),
            Writer::Elsewhere { key, .. } => (
                listed(view, key),
                announced(view, key, MANAGE_FEATURE),
            ),
        };
        Self { facts, files, view, here, reachable, takes, now }
    }

    /// The actions for `row`, in the order a client offers them. `trying`: it's being reached
    /// again now (Connect was asked).
    pub fn actions(&self, row: &Row, trying: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.why_not(row, What::Rename).is_none() {
            actions.push(json!({"id":"rename","label":"Rename"}));
        }
        if row.relay && row.away && !trying {
            actions.push(json!({"id":"connect","label":"Connect"}));
        }
        if self.why_not(row, What::Remove).is_none() {
            let name = if row.name.is_empty() { "this machine" } else { row.name };
            let last = self.lone_primary(row.key);
            if last && self.facts.wipe_here {
                actions.push(json!({
                    "id":"remove","label":"Remove",
                    "confirm":{"title":format!("Remove Kuvo from {name}?"),"message":"This is the only computer. Kuvo, its sessions and bots are deleted for good.","label":"Remove"},
                    "removal":{"choices":["wipe"],"last":true},
                }));
            } else if !last {
                // The main hands its role over first.
                let setup = self.facts.setup.as_ref();
                let next = setup
                    .filter(|setup| setup.primary == row.key)
                    .and_then(|_| self.next_main(row.key));
                let first = next.map_or_else(
                    || "Your".to_owned(),
                    |next| format!("{} becomes the main computer first. Then your", next.name),
                );
                let message = format!(
                    "{first} other computers stop reaching {name}. It keeps running, with its sessions, and you can add it again later."
                );
                let label = if setup.is_some_and(|setup| setup.checkpointed) { "Unlink" } else { "Remove" };
                let mut action = json!({"id":"remove","label":label});
                action["confirm"] = json!({"title":format!("Remove {name}?"),"message":message,"label":"Remove"});
                if setup.is_some() {
                    // A Mac's Kuvo can't be wiped from another computer, and one that's away is
                    // never left a wipe to do later: it's unlinked, and removed on itself.
                    let choices = if row.mac || row.away { json!(["unlink"]) } else { json!(["unlink","wipe"]) };
                    action["removal"] = json!({"choices":choices});
                    if row.away && !row.here {
                        // (`files`: said back as the person goes on, so they aren't asked again.)
                        let lost = &self.files.elsewhere;
                        let mut line = "Your other computers stop trusting it at once. Its files stay as they are.".to_owned();
                        if lost.files > 0 {
                            line = format!("{line} {} Your other computers can’t open {} once {name} is removed.",
                                lost.may_be_only_on(name), if lost.files == 1 { "it" } else { "them" });
                        }
                        action["removal"]["away"] = json!({
                            "title": format!("Remove {name}?"),
                            "line": line,
                            "note": "Not while it can’t be reached. Once it’s back, remove Kuvo on it to delete them.",
                            "button": "Remove",
                        });
                        if lost.files > 0 {
                            action["removal"]["away"]["files"] = lost.files.into();
                        }
                    }
                    if next.is_some() {
                        action["removal"]["handOver"] = Value::String(message);
                    }
                }
                actions.push(action);
            }
        }
        actions
            .into_iter()
            .map(|action| serde_json::from_value(action).expect("a computer action fits the route"))
            .collect()
    }

    /// Why `row` can't be renamed or removed from here, in words a client shows; `None` when it can.
    fn why_not(&self, row: &Row, what: What) -> Option<String> {
        let name = if row.name.is_empty() { "This computer" } else { row.name };
        let setup = self.facts.setup.as_ref();
        let managed = setup.is_some_and(|setup| setup.managed);
        if what == What::Remove && !row.key.is_empty() && setup.is_some_and(|setup| setup.primary == row.key) {
            return (!self.lone_primary(row.key) && self.next_main(row.key).is_none())
                .then(|| PRIMARY_UNLINK.to_owned());
        }
        if row.mac && !managed {
            return Some(match what {
                What::Rename => format!("{name} is a Mac: it goes by the name it has there."),
                What::Remove => "A Mac can't be removed from here.".to_owned(),
            });
        }
        if what == What::Remove && row.here && !managed {
            return Some(format!(
                "{} can't remove itself: remove it from another of your computers.",
                self.here
            ));
        }
        let writer = match &self.facts.writer {
            Writer::None if self.facts.macs > 1 => {
                let verb = match what {
                    What::Rename => "Rename",
                    What::Remove => "Remove",
                };
                return Some(format!("{verb} {name} from the Mac that added it."));
            }
            Writer::None => {
                return Some(format!(
                    "No Mac keeps {name}'s record, so it can't be {} from here.",
                    what.done()
                ));
            }
            Writer::Here => self.here,
            Writer::Elsewhere { name, .. } => name.as_str(),
        };
        if !self.reachable {
            return Some(format!(
                "{} can't reach {writer}, which keeps your machines' records, so {name} wasn't {}. Try again once {writer} is back.",
                self.here,
                what.done()
            ));
        }
        if row.key.is_empty() || !self.facts.machines.contains(row.key) {
            return Some(format!(
                "{name} isn't one of {writer}’s machines, so it can't be {} from here.",
                what.done()
            ));
        }
        if !self.takes {
            return Some(format!(
                "{writer} needs a newer version of Kuvo to {} your machines. It updates by itself: try again once it has.",
                what.verb()
            ));
        }
        None
    }

    /// The only computer of a setup it leads.
    fn lone_primary(&self, key: &str) -> bool {
        self.facts
            .setup
            .as_ref()
            .is_some_and(|setup| setup.main_here && setup.primary == key)
            && self.view.roster.members.is_empty()
    }

    /// Who would take over as main from `except`: a signed, settled member this computer hears
    /// (and that takes relay leases), at hand first, then machines, then by name.
    fn next_main(&self, except: &str) -> Option<&Candidate> {
        next_main(self.facts.setup.as_ref()?, self.view, except, self.now)
    }
}

/// Who takes over when the main computer `except` is unlinked: a computer that's reachable and
/// can lead, always-on computers (machines) first (TypeScript `nextMain`). None when there's none.
pub fn next_main<'s>(
    setup: &'s SetupFacts,
    view: &View,
    except: &str,
    now: crate::reach::Millis,
) -> Option<&'s Candidate> {
    let own = view.roster.here.map(|key| kuvo_wire::keys::encode(&key)).unwrap_or_default();
    let rank = |candidate: &Candidate| {
        let present = candidate.key == own
            || !view.reach.peer_is_away(&candidate.key, heard(view, &candidate.key), now);
        u8::from(present) * 2 + u8::from(candidate.machine)
    };
    let mut candidates: Vec<_> = setup
        .boxes
        .iter()
        .filter(|candidate| {
            candidate.key != except
                && candidate.signed
                && !candidate.provisional
                && (candidate.key == own
                    || (announced(view, &candidate.key, RELAY_LEASE_FEATURE)
                        && listed(view, &candidate.key)))
        })
        .collect();
    candidates.sort_by(|a, b| rank(b).cmp(&rank(a)).then_with(|| a.name.cmp(&b.name)));
    candidates.into_iter().next()
}

fn listed(view: &View, key: &str) -> bool {
    view.roster
        .members
        .iter()
        .any(|member| kuvo_wire::keys::encode(&member.key) == key)
}

fn announced(view: &View, key: &str, feature: &str) -> bool {
    view.announced
        .get(key)
        .and_then(|said| said.features.as_ref())
        .is_some_and(|features| features.iter().any(|name| name == feature))
}

fn heard(view: &View, key: &str) -> Option<crate::reach::Millis> {
    view.announced.get(key).and_then(|said| said.heard)
}

#[cfg(test)]
mod tests {
    use super::ItemFiles;

    #[test]
    fn a_person_hears_how_many_files_may_be_lost_and_on_which_items() {
        let files = |files, items: &[&str]| ItemFiles { files, items: items.iter().map(|&item| item.into()).collect() }.may_be_only_on("Studio");
        assert_eq!(files(1, &["#4"]), "A file of a Work Queue item (#4) may be only on Studio.");
        assert_eq!(files(3, &["#4"]), "3 files of a Work Queue item (#4) may be only on Studio.");
        assert_eq!(files(9, &["#1", "#2", "#3", "#4", "#5", "#6", "#7"]),
            "9 files of Work Queue items (#1, #2, #3, #4, #5 and 2 more) may be only on Studio.");
        assert_eq!(files(0, &[]), "Files of Work Queue items may be only on Studio.");
    }
}
