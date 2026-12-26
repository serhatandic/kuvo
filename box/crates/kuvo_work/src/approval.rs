//! How much a conversation's agent does on its own (PROTOCOL.md, "Approval"): Ask First, Accept
//! Edits, Auto and Full Access, kept with the conversation, and the engine's rules made for each
//! with this computer's Settings › Permissions, so a Don't Allow there holds in every one.
//!
//! Auto needs the sandbox; this box runs none yet, so a conversation set to Auto asks first, and
//! says why. Full Access is had once you confirmed it here.

use std::path::{Path, PathBuf};

use kuvo_store::{new_sessions::Start, session_rules};
pub use kuvo_store::session_rules::{Approval, Rule, refreshed_rules};
use kuvo_store::session_rules::{asks_for, made_for, never_held};
use serde_json::{Map, Value, json};

/// Why one can't be had here now, as a word a client maps and in words.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unavailable {
    pub reason: &'static str,
    pub why: &'static str,
}

const WINDOWS: &str = "Coming soon on Windows.";
/// Why Auto can't be had elsewhere: it's left out of this version.
const NOT_IN_THIS_VERSION: &str = "Auto isn't available in this version.";

/// A conversation's approval as it's kept: the one kept with it (`stored`), what its rules are
/// made for (`applied`), and what it comes to here now (`effective`, `held` why that's less).
#[derive(Clone, Debug)]
pub struct Kept {
    pub approval: Approval,
    pub stored: bool,
    pub applied: Option<Approval>,
    pub effective: Approval,
    pub held: Option<Unavailable>,
    /// A conversation a client made that waits for the box to keep its approval.
    pub pending: bool,
}

/// This computer's approvals: what you confirmed and how sessions start, and its
/// Settings › Permissions.
#[derive(Clone)]
pub struct Approvals {
    home: PathBuf,
    is_mac: bool,
}

impl Approvals {
    pub fn new(home: &Path, is_mac: bool) -> Self {
        Self {
            home: home.to_owned(),
            is_mac,
        }
    }

    fn kept(&self) -> Map<String, Value> {
        kuvo_store::new_sessions::approvals(&self.home)
    }

    /// Full Access and permission to start work remotely are one durable change when both are given.
    pub fn change_access(&self, full: Option<bool>, other: Option<bool>) -> std::io::Result<()> {
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| {
            if let Some(on) = full {
                let mut start = Start::of(kept);
                // (Only here: the other computers go on as they are.)
                if !on && start.here() == Approval::FullAccess.word() {
                    start.own = Some(Approval::AskFirst.word().into());
                    start.keep(kept);
                }
                kept.insert("fullAccess".into(), json!(on));
            }
            if let Some(on) = other {
                kept.insert("otherComputers".into(), json!(on));
            }
        })
    }

    /// Whether your other computers may start work here: until you say, off on a Mac, on for a
    /// machine.
    pub fn other_computers_allowed(&self) -> bool {
        match kuvo_store::new_sessions::read_approvals(&self.home) {
            Ok(kept) => kept.get("otherComputers").and_then(Value::as_bool).unwrap_or(!self.is_mac),
            Err(error) => {
                eprintln!("Kuvo could not read approval for work from other computers: {error}");
                false
            }
        }
    }

    /// How new sessions start.
    pub fn start(&self) -> std::io::Result<Start> {
        kuvo_store::new_sessions::start(&self.home)
    }

    /// This computer's own way to start sessions; none: as on every computer.
    pub fn start_here(&self, mode: Option<&str>) -> std::io::Result<()> {
        kuvo_store::new_sessions::change_start(&self.home, |start| start.own = mode.map(str::to_owned))
    }

    /// Whether you confirmed Full Access on this computer.
    pub fn full_access_allowed(&self) -> bool {
        self.kept().get("fullAccess") == Some(&Value::Bool(true))
    }

    /// The approval a new conversation here gets where nothing says, as Settings › Permissions has
    /// it: Ask First until you choose.
    pub fn default_approval(&self) -> Approval {
        let kept = self.kept();
        let wanted = kept
            .get("last")
            .and_then(Approval::of)
            .filter(|last| {
                *last != Approval::FullAccess || kept.get("fullAccess") == Some(&Value::Bool(true))
            })
            .unwrap_or(Approval::AskFirst);
        if wanted == Approval::Auto {
            Approval::AskFirst
        } else {
            wanted
        }
    }

    /// What a new bot here works with: Full Access, which making one confirms for this computer,
    /// unless you turned it off here. How your own sessions start stays as it is.
    pub fn for_new_bot(&self) -> std::io::Result<Approval> {
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| {
            let start = Start::of(kept);
            let on = kept.entry("fullAccess").or_insert(json!(true)) == &json!(true);
            if Start::of(kept).here() != start.here() {
                start.keep(kept);
            }
            on
        }).map(|on| if on { Approval::FullAccess } else { self.default_approval() })
    }

    /// When this box first kept approvals for new conversations (kept the first time it's asked).
    pub fn since(&self) -> std::io::Result<f64> {
        if let Some(since) = self.kept().get("since").and_then(Value::as_f64) {
            return Ok(since);
        }
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| {
            if let Some(since) = kept.get("since").and_then(Value::as_f64) {
                return since;
            }
            // (Nobody chose how sessions start here yet: the setup's choice counts, once it has one.)
            if !kept.contains_key("last") {
                kept.entry("everywhere").or_insert(Value::Null);
            }
            let now = kuvo_store::now_ms();
            kept.insert("since".into(), json!(now));
            now as f64
        })
    }

    /// A read has no way to undo the failed initialization: no conversation
    /// can be classified as predating approvals while it cannot be recorded.
    pub(crate) fn since_for_read(&self) -> f64 {
        self.since().unwrap_or_else(|error| {
            eprintln!("Kuvo could not keep the approvals start time: {error}");
            0.0
        })
    }

    /// Whether `approval` can be had here now.
    pub fn unavailable(&self, approval: Approval) -> Option<Unavailable> {
        match approval {
            Approval::FullAccess if !self.full_access_allowed() => Some(Unavailable {
                reason: "fullAccessOff",
                why: kuvo_protocol::approval::FULL_ACCESS_OFF,
            }),
            // (Windows' words only on Windows: elsewhere, why it is so there.)
            Approval::Auto if cfg!(windows) => Some(Unavailable {
                reason: "windows",
                why: WINDOWS,
            }),
            Approval::Auto => Some(Unavailable {
                // COMPAT(2027-03-11): (since 2026-11-30) the shared wire enum uses this legacy code for Auto.
                // Goes after all supported clients and peers understand the replacement Auto code.
                reason: "sandbox",
                why: NOT_IN_THIS_VERSION,
            }),
            _ => None,
        }
    }

    /// What `wanted` comes to here now, and why it's less.
    pub fn effective(&self, wanted: Approval) -> (Approval, Option<Unavailable>) {
        let mut approval = wanted;
        let mut held = None;
        if approval == Approval::FullAccess
            && let Some(not) = self.unavailable(approval)
        {
            held = Some(not);
            approval = Approval::Auto;
        }
        if approval == Approval::Auto {
            approval = Approval::AskFirst;
        }
        (approval, held)
    }

    /// This box's Settings › Permissions, or none where they can't be read or aren't its own yet.
    pub fn permissions_here(&self) -> Option<Vec<Rule>> {
        session_rules::yours(&self.home, self.is_mac)
    }

    /// The rules a conversation runs with for `approval`: made with Settings › Permissions as they
    /// are (or, where they aren't its own, the Don't Allows it has), its own folders kept, and the
    /// Don't Allows it brought from its lead's computer (`held`) last.
    pub fn rules(&self, approval: Approval, current: &[Rule], held: &[Rule]) -> Vec<Rule> {
        session_rules::rules(approval, current, held, self.permissions_here().as_deref())
    }

    /// A bot's conversation's approval (`approvalOf` for a bot).
    pub fn of_bot(&self, rules: &[Rule], metadata: Option<&Value>) -> Kept {
        let session = json!({ "permissions": rules, "metadata": metadata });
        self.of(&session, true, self.since_for_read(), self.default_approval())
    }

    /// A conversation's approval (`approvalOf`): the one kept with it while its rules are still
    /// those the box made for it; one a client made with an approval alone is that, `pending`
    /// until its rules are made; else as its rules say. Asking before commands is Ask First; for
    /// one from before this box kept approvals (`since`), nothing asking is Full Access, as it ran;
    /// for one a client made since with nothing held back as a whole, this computer's default
    /// (`by_default`), `pending` too. A bot's, unkept, gets the default; one the box made itself,
    /// a subagent's or one with other rules, Auto (a subagent's, Ask First).
    pub fn of(&self, session: &Value, bot: bool, since: f64, by_default: Approval) -> Kept {
        let rules: Vec<Rule> = session["permissions"]
            .as_array()
            .map(|rules| rules.iter().filter_map(Rule::of).collect())
            .unwrap_or_default();
        let own = session["metadata"].get("kuvo");
        let kept = own.and_then(|own| own.get("approval"));
        let applied = own.and_then(|own| own.get("applied"));
        if let (Some(kept), Some(applied)) =
            (kept.and_then(Approval::of), applied.and_then(Approval::of))
            && made_for(&rules, applied)
        {
            let (effective, held) = self.effective(kept);
            return Kept {
                approval: kept,
                stored: true,
                applied: Some(applied),
                effective,
                held,
                pending: false,
            };
        }
        let asked = kept.and_then(Approval::of).filter(|_| applied.is_none());
        let parent = session["parentID"]
            .as_str()
            .is_some_and(|parent| !parent.is_empty());
        let box_made = own.and_then(Value::as_object).is_some_and(|marks| {
            ["bot", "by", "startedBy", "engineFor", "reviewPart", kuvo_engine::old_seat::NOTE]
                .iter()
                .any(|mark| marks.contains_key(*mark))
        });
        // (One that came from another computer has had a mode since: `session_rules::arrive`.)
        let before = kept.is_none()
            && session["time"]["created"]
                .as_f64()
                .is_some_and(|created| created < since);
        let whole = rules.iter().any(|rule| {
            rule.resource == "*"
                && rule.effect != "allow"
                && matches!(rule.action.as_str(), "shell" | "edit" | "*")
        });
        let fresh = kept.is_none() && !box_made && !parent && !before && !whole;
        let guessed = asked.unwrap_or(if asks_for(&rules, "shell") {
            Approval::AskFirst
        } else if bot {
            by_default
        } else if parent {
            Approval::AskFirst
        } else if fresh {
            by_default
        } else if before && !box_made {
            Approval::FullAccess
        } else {
            Approval::Auto
        });
        let pending = (asked.is_some() || fresh) && !parent && !bot;
        // (One from before runs as it ran, whatever's switched on here now.)
        if !bot && !pending && before && !box_made && guessed != Approval::Auto {
            return Kept {
                approval: guessed,
                stored: false,
                applied: None,
                effective: guessed,
                held: None,
                pending,
            };
        }
        let (effective, held) = self.effective(guessed);
        Kept {
            approval: guessed,
            stored: false,
            applied: None,
            effective,
            held,
            pending,
        }
    }

    /// Whether rules made for `applied` lack what Auto and Full Access never hold, or keep the asks
    /// a box before put in a bot's: then they're made again.
    pub fn made_before(&self, rules: &[Rule], applied: Approval) -> bool {
        has_former_asks(rules, &self.permissions_here().unwrap_or_default())
            || (matches!(applied, Approval::Auto | Approval::FullAccess)
                && !never_held().iter().all(|rule| rules.contains(rule)))
    }
}

mod former;
mod service;
pub(crate) use former::{has_former_asks, without_former_asks};
pub use service::ApprovalService;

#[cfg(test)]
mod tests;
