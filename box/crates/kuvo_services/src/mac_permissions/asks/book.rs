//! One small file per waiter. A decision is written once for the whole switch before
//! anyone is woken. A crash during delivery leaves that decision and the remaining waiters.
//! A replay has the same message id. No conversation history or Helper observation is saved.
use super::*;
use kuvo_store::files::{create_private_dirs, write_secret};
use std::{collections::BTreeMap, io};

const DAY: u64 = 24 * 60 * 60 * 1000;
const LIMIT: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Waiter {
    v: u8,
    pub id: String,
    pub permission: Permission,
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child: Option<String>,
    pub why: String,
    pub at: u64,
}

impl Waiter {
    pub fn asked_by(&self, session: &str) -> bool {
        self.session == session || self.child.as_deref() == Some(session)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Decision {
    v: u8,
    pub allowed: bool,
    pub at: u64,
}

impl Decision {
    // An unreachable conversation cannot extend the decision for everyone else.
    // An unanswered card has no deadline.
    pub fn expired(self, now: u64) -> bool {
        now.saturating_sub(self.at) >= DAY
    }
}

#[derive(Default)]
pub(super) struct Switch {
    pub waiters: Vec<Waiter>,
    pub decision: Option<Decision>,
    /// Last successful Open on this switch. The card keeps its help after fast checks end.
    pub opened_at: Option<tokio::time::Instant>,
    pub view: View,
}

impl Switch {
    pub fn owner(&self) -> Option<&Waiter> {
        if self.decision.is_some() {
            None
        } else {
            self.waiters.first()
        }
    }
}

pub(super) struct Book {
    folder: PathBuf,
    switches: BTreeMap<Permission, Switch>,
}

impl Book {
    pub fn read(home: &Path) -> Self {
        let folder = home.join("run/mac-asks");
        let mut switches = BTreeMap::new();
        for permission in Permission::ALL {
            let decision = fs::read(folder.join(format!("{}.json", permission.name())))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Decision>(&bytes).ok())
                .filter(|d| d.v == 1);
            switches.insert(
                permission,
                Switch {
                    decision,
                    ..Default::default()
                },
            );
        }
        for file in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = file.path();
            let Some(id) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            if !id.starts_with("mac_") || path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(waiter) = serde_json::from_slice::<Waiter>(&bytes)
                && waiter.v == 1
                && waiter.id == id
            {
                switches.get_mut(&waiter.permission).unwrap().waiters.push(waiter);
            }
        }
        for switch in switches.values_mut() {
            switch.waiters.sort_by_key(|waiter| waiter.at);
        }
        Self { folder, switches }
    }

    pub fn get(&self, key: Permission) -> &Switch {
        &self.switches[&key]
    }

    pub fn get_mut(&mut self, key: Permission) -> &mut Switch {
        self.switches.get_mut(&key).expect("all three switches")
    }

    pub fn pending(&self) -> bool {
        self.switches.values().any(|s| !s.waiters.is_empty())
    }

    pub fn has_card(&self) -> bool {
        self.switches.values().any(|s| s.owner().is_some())
    }

    pub fn recently_opened(&self) -> bool {
        self.switches
            .values()
            .any(|switch| switch.owner().is_some() && switch.opened_at.is_some_and(|at| at.elapsed() < WAITED))
    }

    pub fn waiters(&self) -> Vec<Waiter> {
        self.switches.values().filter(|s| s.decision.is_none())
            .flat_map(|s| s.waiters.iter().cloned()).collect()
    }

    pub fn waiting(&self) -> Vec<ExternalWaiting> {
        self.switches
            .values()
            .filter_map(Switch::owner)
            .map(|first| ExternalWaiting {
                id: first.id.clone(),
                at: first.at,
                session: first.session.clone(),
                child: first.child.clone(),
                kind: ExternalAskKind::Mac,
                posted: true,
            })
            .collect()
    }

    pub fn add(&mut self, permission: Permission, session: &str, child: Option<&str>, why: String, now: u64) -> io::Result<()> {
        if self.switches.values().map(|s| s.waiters.len()).sum::<usize>() >= LIMIT {
            return Err(io::Error::other("Too many conversations waiting on this Mac."));
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Couldn't name the ask."))?;
        let id = format!("mac_{:032x}", u128::from_le_bytes(bytes));
        let at = self
            .get(permission)
            .waiters
            .last()
            .map_or(now, |last| now.max(last.at.saturating_add(1)));
        let waiter = Waiter {
            v: 1,
            id,
            permission,
            session: session.into(),
            child: child.map(str::to_owned),
            why,
            at,
        };
        create_private_dirs(&self.folder)?;
        write_secret(
            &self.folder.join(format!("{}.json", waiter.id)),
            &serde_json::to_vec(&waiter)?,
        )?;
        self.get_mut(permission).waiters.push(waiter);
        Ok(())
    }

    pub fn decide(&mut self, key: Permission, allowed: bool, now: u64) -> io::Result<()> {
        if self.get(key).owner().is_none() {
            return Ok(());
        }
        let decision = Decision { v: 1, at: now, allowed };
        write_secret(
            &self.folder.join(format!("{}.json", key.name())),
            &serde_json::to_vec(&decision)?,
        )?;
        self.get_mut(key).decision = Some(decision);
        Ok(())
    }

    // The Not Now after joining is independent. A refusal in conversation quiets this
    // switch for all agents for a day, or until it is seen allowed, whichever comes first.
    pub fn clear_settled(&mut self, key: Permission, allowed: bool, now: u64) -> io::Result<()> {
        let Some(decision) = self.get(key).decision else { return Ok(()) };
        let expired = decision.expired(now);
        if expired {
            // A new request can beat the next retry. Retire the old waiters first
            // so even a restart between removals cannot reopen their question.
            while let Some(id) = self.get(key).waiters.last().map(|w| w.id.clone()) {
                self.forget(key, &id)?;
            }
        }
        if self.get(key).waiters.is_empty() && (decision.allowed || allowed || expired) {
            remove(&self.folder.join(format!("{}.json", key.name())))?;
            self.get_mut(key).decision = None;
        }
        Ok(())
    }

    pub fn forget(&mut self, key: Permission, id: &str) -> io::Result<()> {
        if !self.get(key).waiters.iter().any(|w| w.id == id) {
            return Ok(());
        }
        remove(&self.folder.join(format!("{id}.json")))?;
        let switch = self.get_mut(key);
        switch.waiters.retain(|w| w.id != id);
        if switch.waiters.is_empty() {
            switch.opened_at = None;
            switch.view = View::default();
        }
        Ok(())
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
