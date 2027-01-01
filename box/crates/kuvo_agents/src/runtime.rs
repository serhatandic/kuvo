//! Contract between the resident and its vendor adapters.

use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
};

use crate::{
    accounts::{Account, Accounts, AgentKind, Provider},
    hold::{Controller, Directory, Record, Replay, TurnNote},
    roster::{Factory, Roster},
    session_store::SessionStore,
};
use kuvo_store::home::Home;

pub type AdapterCall<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

/// An adapter decides whether it can reconstruct its protocol state before
/// taking ownership of a holder. The resident owns account selection and replay.
pub trait Adoption: Send + Sync {
    fn accepts(&self, record: &Record, turns: &BTreeMap<String, TurnNote>) -> bool;
    /// Take ownership of the controller and start reading the replay. Return
    /// after installing the reader so other holders can be adopted.
    fn attach<'a>(
        &'a self,
        account: &'a Account,
        record: Record,
        turns: BTreeMap<String, TurnNote>,
        controller: Controller,
    ) -> AdapterCall<'a, ()>;

    /// Native children may outlive the parent turn; an adapter that keeps their
    /// protocol state supplies the oldest relevant holder position as well.
    fn background_replay(&self, _record: &Record) -> Option<u64> {
        None
    }

    /// Restore idle background work from the attached process, without starting a turn.
    fn restore_idle<'a>(
        &'a self,
        _store: &'a SessionStore,
        _record: &'a Record,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The resident won't take up this attached turn after all: its
    /// conversation is gone or has moved on, or `Thread::start` with
    /// `TurnKind::Recover` failed. Stop the held agent unless another turn
    /// taken up in it still runs.
    fn let_go<'a>(&'a self, _turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Work carried by an adapter's own server, even with no open turn
    /// or holder. Take it up before callers can observe an empty work list.
    fn restore_background<'a>(&'a self, _store: &'a SessionStore) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Turns it carries across a resident replacement itself, outside a holder: as the resident
    /// making way hands them over, the ones under way; as the next starts, the ones the last left.
    fn carried_turns(&self) -> AdapterCall<'_, Vec<TurnNote>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Check each saved turn at the point its conversation can attach.
    /// An error leaves it reserved for another check, without starting work.
    fn resume_turn<'a>(&'a self, _turn: &'a TurnNote) -> AdapterCall<'a, bool> {
        Box::pin(async { Ok(true) })
    }
}

#[derive(Clone)]
pub struct Runtime {
    accounts: Accounts,
    holders: Directory,
    sessions: SessionStore,
}

#[derive(Debug)]
pub struct RecoveryFailure {
    pub holder: String,
    pub error: io::Error,
}

#[derive(Clone)]
pub struct AdoptedTurn {
    pub provider: Provider,
    pub note: TurnNote,
}

impl Runtime {
    pub fn for_home(home: &Home) -> Self {
        Self {
            accounts: Accounts::for_home(home),
            holders: Directory::for_home(home),
            sessions: SessionStore::new(home.root().join("agents/sessions")),
        }
    }

    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    pub fn holders(&self) -> &Directory {
        &self.holders
    }

    pub fn sessions(&self) -> &SessionStore {
        &self.sessions
    }

    /// Initialize the adapters and restore their holders before publishing
    /// readiness. The caller supplies the compiled vendor factories.
    pub async fn activate(
        &self,
        factories: &HashMap<AgentKind, Arc<dyn Factory>>,
    ) -> io::Result<(Roster, Vec<RecoveryFailure>)> {
        let (roster, failures, _) = self.activate_with_turns(factories).await?;
        Ok((roster, failures))
    }

    pub(crate) async fn activate_with_turns(
        &self,
        factories: &HashMap<AgentKind, Arc<dyn Factory>>,
    ) -> io::Result<(Roster, Vec<RecoveryFailure>, Vec<AdoptedTurn>)> {
        let mut roster = Roster::default();
        roster.reconcile_startup(&self.accounts, factories).await?;
        let (failures, turns) = self.recover_with_turns(&roster.recovery_adapters()).await?;
        Ok((roster, failures, turns))
    }

    /// The conversations whose turns go on in held agents: the next
    /// resident can take them up.
    pub async fn held_sessions(&self) -> io::Result<std::collections::BTreeSet<String>> {
        let mut held = std::collections::BTreeSet::new();
        for record in self.holders.records().await? {
            let Ok(turns) = record.turns() else { continue };
            held.extend(
                turns
                    .into_values()
                    .filter(|turn| turn.turn.is_some())
                    .map(|turn| turn.session),
            );
        }
        Ok(held)
    }

    /// The live held conversations as an exhaustive read for attachment retention.
    pub async fn retention_held_sessions(&self) -> io::Result<std::collections::BTreeSet<String>> {
        let mut held = std::collections::BTreeSet::new();
        for record in self.holders.retention_records().await? {
            held.extend(record.turns()?.into_values()
                .filter(|turn| turn.turn.is_some())
                .map(|turn| turn.session));
        }
        Ok(held)
    }

    /// Conversations whose live holders may still have a tools credential, including
    /// idle background work. Incomplete inventory must not revoke any keys.
    pub async fn take_up_tools(&self, relay: &crate::tool_relay::ToolRelay) -> io::Result<()> {
        relay.listen(None).await?;
        let mut held = std::collections::BTreeSet::new();
        // (Those told of a port before there was the socket.)
        let mut told = std::collections::BTreeSet::new();
        let told_until = relay.told_port().unwrap_or_default();
        for record in self.holders.retention_records().await.map_err(|error| {
            io::Error::new(error.kind(), "Could not read every holder record.")
        })? {
            if record.exited.is_some() {
                continue;
            }
            let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid holder session metadata.");
            let mut sessions = record.turns().map_err(|_| invalid())?.into_values().map(|turn| turn.session)
                .collect::<std::collections::BTreeSet<_>>();
            if let Some(session) = record.meta.get("session") {
                sessions.insert(session.as_str().ok_or_else(invalid)?.to_owned());
            }
            if let Some(working) = record.meta.get("backgroundSessions") {
                sessions.extend(working.as_object().ok_or_else(invalid)?.keys().cloned());
            }
            if let Some(notes) = record.meta.get("sessions") {
                for note in notes.as_object().ok_or_else(invalid)?.values() {
                    sessions.insert(note.get("session").and_then(serde_json::Value::as_str)
                        .ok_or_else(invalid)?.to_owned());
                }
            }
            if record.started < told_until {
                told.extend(sessions.iter().cloned());
            }
            held.append(&mut sessions);
        }
        relay.keep_told(&told)?;
        relay.keep_keys(&held)
    }

    /// Read only the saved session header. Model routing does not need to open
    /// the conversation or resume the agent to find its working directory.
    pub async fn session_folder(&self, id: &str) -> io::Result<Option<String>> {
        Ok(self
            .sessions
            .read(id)
            .await?
            .and_then(|session| session.directory().map(str::to_owned)))
    }

    /// Give each recoverable stream to its account's adapter. An unavailable
    /// adapter leaves the stream for the holder's ordinary orphan deadline.
    pub async fn recover(
        &self,
        adapters: &HashMap<Provider, Arc<dyn Adoption>>,
    ) -> io::Result<Vec<RecoveryFailure>> {
        let (failures, _) = self.recover_with_turns(adapters).await?;
        Ok(failures)
    }

    async fn recover_with_turns(
        &self,
        adapters: &HashMap<Provider, Arc<dyn Adoption>>,
    ) -> io::Result<(Vec<RecoveryFailure>, Vec<AdoptedTurn>)> {
        let accounts = self.accounts.available_at_start().await;
        let mut failed = Vec::new();
        let mut adopted = Vec::new();
        for record in self.holders.records().await? {
            let Some(provider) = record
                .meta
                .get("provider")
                .and_then(serde_json::Value::as_str)
                .and_then(Provider::parse)
            else {
                continue;
            };
            let (Some(adapter), Some(account)) = (
                adapters.get(&provider),
                accounts
                    .iter()
                    .find(|account| account.provider() == provider),
            ) else {
                continue;
            };
            let holder = record.id.clone();
            match self.take_up(adapter.as_ref(), account, record).await {
                Ok(turns) => adopted.extend(turns.into_values().map(|note| AdoptedTurn {
                    provider: provider.clone(),
                    note,
                })),
                Err(error) => failed.push(RecoveryFailure { holder, error }),
            }
        }
        for (provider, adapter) in adapters {
            if let Err(error) = adapter.restore_background(&self.sessions).await {
                eprintln!("Kuvo could not restore background work for {provider}: {error}");
            }
            if let Ok(turns) = adapter.carried_turns().await {
                adopted.extend(turns.into_iter().map(|note| AdoptedTurn { provider: provider.clone(), note }));
            }
        }
        Ok((failed, adopted))
    }

    async fn take_up(
        &self,
        adapter: &dyn Adoption,
        account: &Account,
        mut record: Record,
    ) -> io::Result<BTreeMap<String, TurnNote>> {
        let mut turns = record.turns()?;
        if !adapter.accepts(&record, &turns) {
            return Ok(BTreeMap::new());
        }
        let replay = turns
            .values()
            .map(|turn| turn.from)
            .chain(adapter.background_replay(&record))
            .min()
            .map_or_else(
                || {
                    if record.meta.contains_key("claudeTasks")
                        || record.meta.contains_key("backgroundSessions")
                    {
                        Replay::Acknowledged
                    } else {
                        Replay::Idle
                    }
                },
                Replay::Recover,
            );
        let mut controller = self.holders.adopt(&record, replay).await?;
        // The previous controller's last frame can land between listing
        // the record and fencing it. The welcome includes that frame. If
        // the listing was idle, it may also have skipped the agent's reply.
        if record.meta.get("turns") != controller.welcome.meta.get("turns") {
            record.meta = controller.welcome.meta.clone();
            turns = record.turns()?;
            if let Some(from) = turns.values().map(|turn| turn.from).min()
                && from < controller.cursor && !controller.welcome.gap
            {
                record.generation = controller.welcome.generation;
                controller = self.holders.adopt(&record, Replay::Recover(from)).await?;
            }
        }
        if !record.bounded_journal() {
            // The old process cannot learn the new journal policy. Release its
            // existing reservation immediately; adapters retire it when quiet.
            controller.input.unpin().await?;
        }
        if controller.welcome.gap {
            for note in turns.values_mut() {
                if note.from < controller.cursor {
                    note.replay_gap = true;
                }
            }
        }
        record.meta = controller.welcome.meta.clone();
        adapter
            .attach(account, record.clone(), turns.clone(), controller)
            .await?;
        adapter.restore_idle(&self.sessions, &record).await?;
        Ok(turns)
    }
}
