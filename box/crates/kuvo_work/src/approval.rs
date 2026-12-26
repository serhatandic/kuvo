//! How much a conversation's agent does on its own (PROTOCOL.md, "Approval"): Ask First, Accept
//! Edits, Auto and Full Access, kept with the conversation, and the engine's rules made for each
//! with this computer's Settings › Permissions, so a Don't Allow there holds in every one.
//!
//! Auto needs the sandbox; this box runs none yet, so a conversation set to Auto asks first, and
//! says why. Full Access is had once you confirmed it here.

use std::path::{Path, PathBuf};

use kuvo_store::{new_sessions::Start, session_rules::{self, Here}};
pub use kuvo_store::session_rules::{Approval, Rule, refreshed_rules};
use kuvo_store::session_rules::never_held;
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

    /// What this computer has a say in for every conversation, as it's set now.
    pub fn here(&self) -> Here {
        Here::read(&self.home, self.is_mac)
    }

    /// The approval a new conversation here gets where nothing says.
    pub fn default_approval(&self) -> Approval {
        self.here().start()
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
        let held = self.unavailable(wanted).filter(|_| wanted == Approval::FullAccess);
        (self.here().allows(wanted), held)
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

    /// A bot's conversation's approval.
    pub fn of_bot(&self, rules: &[Rule], metadata: Option<&Value>) -> Kept {
        let session = json!({ "permissions": rules, "metadata": metadata });
        self.of(&session, true, &self.here())
    }

    /// A conversation's approval, as it goes by it (`session_rules::mode`), for who shows it or
    /// keeps its rules made. (A bot's own is the bots' to keep, in its turn.)
    pub fn of(&self, session: &Value, bot: bool, here: &Here) -> Kept {
        let mode = session_rules::mode(session, here);
        Kept {
            approval: mode.set,
            stored: mode.applied.is_some(),
            applied: mode.applied,
            effective: mode.now,
            held: (mode.now < mode.set).then(|| self.effective(mode.set).1).flatten(),
            pending: mode.pending && !bot,
        }
    }

    /// COMPAT(2027-03-11): Each conversation from before this computer had approvals is kept with the one it has
    /// run with, once, before any of them runs (`session_rules::keep_former`). Where that can't be
    /// done it's tried again at the next start, and until then they start as new ones do.
    /// Goes when supported upgrades and restores no longer bring conversations of 0.7.
    pub async fn keep_former(&self, sessions: &kuvo_agents::session_store::SessionStore) -> std::io::Result<usize> {
        const KEPT: &str = "formerKept";
        if kuvo_store::new_sessions::read_approvals(&self.home)?.get(KEPT) == Some(&json!(true)) {
            return Ok(0);
        }
        // (Thousands of them take seconds on a slow disk: a start that writes them isn't one that hangs.)
        let _moving = kuvo_store::moving::Moving::begins(&self.home.join("run"));
        self.since()?;
        let came = kuvo_peers::moves::arrived_sessions(&self.home.join("run"))?;
        let bots = self.home.join("bots");
        let of_bots = crate::wakes::folder::names(&bots).iter()
            .map(|bot| crate::wakes::folder::text(&bots.join(bot).join("session")).trim().to_owned()).collect();
        let kept = sessions.keep_former_modes(self.here(), came, of_bots).await?;
        kuvo_store::new_sessions::change_approvals(&self.home, |kept| kept.insert(KEPT.into(), json!(true)))?;
        Ok(kept)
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
