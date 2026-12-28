//! Agents that speak ACP, the Agent Client Protocol (Antigravity's `agy`): the client, and what
//! the agent does its own way (its flavour). A process carries several conversations, each one
//! of its sessions, under one holder: conversations started the same way share it.

mod antigravity;
pub(crate) use antigravity::ASKS_KUVO as ANTIGRAVITY_ASKS;
mod flavour;
mod generate;
pub(crate) mod local;
pub mod opencode_history;
mod projection;
mod records;
mod server;
mod thread;
mod tools;
mod wire;

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use futures_util::future::{BoxFuture, join_all};
use kuvo_store::home::Home;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::Account,
    catalog::Models,
    hold::{Controller, Directory, HoldKind, Record, TurnNote},
    program_updates::Definition,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption},
    session::{SessionContext, Thread},
    sign_in::{Attempt, Request},
    tool_relay::{Holder, ToolRelay},
};

pub use crate::opencode::OpenCodeProgram;
pub use antigravity::retire_earlier_agent as retire_earlier_antigravity;
use flavour::Flavour;
use server::Shared;
use thread::Conversation;

/// COMPAT(2027-03-11): What the retired Grok agent left running, which nothing takes up any more: stopped as a
/// resident starts. The person's own `grok` and its files aren't touched.
/// Goes once no supported old holder can remain.
pub async fn stop_grok_holders(home: &Home) {
    let holders = Directory::for_home(home);
    match holders.records().await {
        Ok(records) => {
            for record in records.iter().filter(|record| record.meta.get("kind").and_then(Value::as_str) == Some("grok")) {
                if let Err(error) = holders.stop(record) {
                    eprintln!("The retired Grok agent couldn't be stopped: {error}");
                }
            }
        }
        Err(error) => eprintln!("Grok's holders: {error}"),
    }
}

/// Makes each Antigravity account's agent.
#[derive(Clone)]
pub struct AcpFactory {
    home: Home,
    holder_binary: PathBuf,
    relay: Option<ToolRelay>,
    feed: Option<crate::feed::Feed>,
}

impl AcpFactory {
    /// `relay`: the resident's, for Kuvo's tools and the
    /// computer's MCP servers.
    pub fn new(
        home: Home,
        holder_binary: PathBuf,
        relay: Option<ToolRelay>,
    ) -> Self {
        Self {
            home,
            holder_binary,
            relay,
            feed: None,
        }
    }

    /// Where its accounts say their sign-in or models changed.
    pub fn with_feed(mut self, feed: crate::feed::Feed) -> Self {
        self.feed = Some(feed);
        self
    }
}

impl Factory for AcpFactory {
    fn create(&self, account: &Account, home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        let provider = account.provider().to_string();
        let flavour = Arc::new(antigravity::Antigravity::new(
            self.home.clone(),
            provider.clone(),
            home,
            self.holder_binary.clone(),
            self.feed.clone(),
        ));
        Ok(Arc::new(Acp {
            shared: Shared::new(
                flavour,
                self.home.clone(),
                self.holder_binary.clone(),
                provider,
            ),
            relay: self.relay.clone(),
            pending_tools: self.relay.as_ref().map_or(0, ToolRelay::allocate_holder),
            threads: Mutex::default(),
        }))
    }
}

struct Acp {
    shared: Arc<Shared>,
    relay: Option<ToolRelay>,
    pending_tools: Holder,
    threads: Mutex<HashMap<String, Conversation>>,
}

impl Acp {
    fn flavour(&self) -> &dyn Flavour {
        self.shared.flavour.as_ref()
    }

    /// Its conversations let go of, and its processes stopped: opened again in new ones as
    /// they're next used.
    async fn stop_all(&self, signed_out: bool) {
        self.shared.halt();
        let threads: Vec<_> = self
            .threads
            .lock()
            .await
            .drain()
            .map(|(_, thread)| thread)
            .collect();
        join_all(threads.iter().map(|thread| thread.close(signed_out))).await;
        self.shared.shutdown().await;
    }

    async fn thread(&self, context: SessionContext) -> Conversation {
        let mut threads = self.threads.lock().await;
        threads
            .entry(context.session_id.clone())
            .or_insert_with(|| {
                let holder = self.relay.as_ref().map_or(0, |relay| {
                    relay.thread_holder(&context.session_id, self.pending_tools)
                });
                Conversation::spawn(self.shared.clone(), self.relay.clone(), holder, context)
            })
            .clone()
    }
}

impl Agent for Acp {
    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        self.flavour().probe()
    }

    /// (Only while it does nothing but wait on what it left running, which isn't known beforehand.)
    fn takes_steers(&self) -> bool {
        false
    }

    fn open_for_usage(&self) -> AdapterCall<'_, Option<crate::roster::UsageOpen>> {
        self.flavour().open_for_usage()
    }

    fn models(&self, refresh: bool) -> AdapterCall<'_, Models> {
        self.flavour().models(refresh)
    }

    fn ask_models(&self) -> AdapterCall<'_, Models> {
        self.flavour().ask_models()
    }

    fn can_generate(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        model: Option<&'a crate::session::ModelRef>,
    ) -> AdapterCall<'a, crate::generate::OneOff> {
        let (shared, prompt, model) = (self.shared.clone(), prompt.to_owned(), model.cloned());
        Box::pin(crate::generate::stoppable(move |stop| generate::answer(shared, prompt, model, stop)))
    }

    /// Read from its home's files, at once: as it is the moment its sign-in ends.
    fn keep_account(&self) -> Duration {
        Duration::ZERO
    }

    /// A process started on another sign-in starts again at its next turn: `credential` is in
    /// its launch key.
    fn login_mark(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { self.flavour().credential() })
    }

    fn sign_in_files(&self) -> Vec<PathBuf> {
        self.flavour().sign_in_files()
    }

    /// Its page's code is pasted back here, or its device code entered, from any device.
    fn remote_sign_in(&self) -> bool {
        true
    }

    /// Summarizes when asked (`/compact`), through `agy`.
    fn compacts(&self) -> bool {
        self.flavour().compacts()
    }

    fn sign_in(&self, request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        self.flavour().sign_in(request)
    }

    /// Its processes keep the sign-in they started with: they stop, and a turn on one fails.
    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            let result = self.flavour().sign_out().await;
            self.stop_all(true).await;
            result
        })
    }

    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stop_all(false).await;
            self.flavour().remove_credentials().await
        })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stop_all(false).await;
            Ok(())
        })
    }

    fn program(&self) -> Option<Definition> {
        self.flavour().program()
    }

    /// Processes on the old program take no new conversations, and stop once quiet.
    fn program_updated(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.shared.retire_all().await;
            Ok(())
        })
    }

    /// The next resident goes on with the turns in the same held processes: each holder keeps
    /// its lines from where its earliest turn began.
    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            let checking = self
                .threads
                .lock()
                .await
                .values()
                .cloned()
                .collect::<Vec<_>>();
            if let Some(error) = join_all(checking.iter().map(Conversation::prepare_records))
                .await
                .into_iter()
                .find_map(Result::err)
            {
                join_all(checking.iter().map(Conversation::unprepare_records)).await;
                return Err(error);
            }
            // A start held for memory must not hold up replacement of the resident.
            self.shared.halt();
            for process in self.shared.running().await {
                let Some(from) = process.earliest_turn() else {
                    process.rpc.prepare_idle().await;
                    continue;
                };
                if !process.rpc.prepare(from).await {
                    join_all(checking.iter().map(Conversation::unprepare_records)).await;
                    return Err(io::Error::other(format!(
                        "{}'s holder couldn't keep its turns for the next resident.",
                        self.shared.name()
                    )));
                }
            }
            let threads: Vec<_> = self
                .threads
                .lock()
                .await
                .drain()
                .map(|(_, thread)| thread)
                .collect();
            let result = join_all(threads.iter().map(Conversation::handover))
                .await
                .into_iter()
                .find_map(Result::err);
            self.shared.detach().await;
            result.map_or(Ok(()), Err)
        })
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async move { Ok(Arc::new(self.thread(context).await) as Arc<dyn Thread>) })
    }
    fn open_sessions(&self) -> AdapterCall<'_, Vec<String>> {
        Box::pin(async move {
            let threads = self.threads.lock().await;
            Ok(threads.keys().cloned().collect())
        })
    }

    fn keeps_working(&self, session: &str) -> AdapterCall<'_, bool> {
        let busy = self.shared.routes().get(session).is_some_and(|route| {
            route.busy.load(std::sync::atomic::Ordering::Relaxed)
        });
        Box::pin(async move { Ok(busy) })
    }

    fn close_thread(&self, session: &str) -> AdapterCall<'_, ()> {
        let session = session.to_owned();
        Box::pin(async move {
            let thread = self.threads.lock().await.remove(&session);
            match thread {
                Some(thread) => thread.close(false).await,
                None => Ok(()),
            }
        })
    }
}

impl Adoption for Acp {
    fn accepts(&self, record: &Record, _turns: &BTreeMap<String, TurnNote>) -> bool {
        let meta = |key: &str| record.meta.get(key).and_then(Value::as_str);
        record.kind == HoldKind::JsonRpc
            && meta("kind") == Some(self.flavour().kind().name())
            && meta("provider") == Some(&self.shared.provider)
            && record.exited.is_none()
            // (Stopped as the resident starts: its conversations go on with `agy`.)
            && !antigravity::earlier_holder(record)
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        record: Record,
        turns: BTreeMap<String, TurnNote>,
        controller: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            if record.meta.get("initialized") != Some(&Value::Bool(true)) {
                self.shared.discard(controller).await;
                return Ok(());
            }
            self.shared
                .adopt(controller, &record.program, !record.bounded_journal())
                .await?;
            if let Some(relay) = &self.relay {
                for turn in turns.values() {
                    relay.resume(&turn.session, self.pending_tools);
                }
            }
            Ok(())
        })
    }

    /// Conversations open in a process taken up, with no turn under way: theirs again as they
    /// are, with what they keep going.
    fn restore_idle<'a>(
        &'a self,
        store: &'a crate::session_store::SessionStore,
        record: &'a Record,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let key = record.meta.get("key").and_then(Value::as_str).unwrap_or("");
            let process = self
                .shared
                .running()
                .await
                .into_iter()
                .find(|process| process.key == key);
            let (Some(process), Some(sessions)) = (
                process,
                record.meta.get("sessions").and_then(Value::as_object),
            ) else {
                return Ok(());
            };
            let turns = record.turns().unwrap_or_default();
            for (native, note) in sessions {
                let Some(session) = note["session"].as_str() else {
                    continue;
                };
                if turns.contains_key(native) {
                    continue;
                }
                let Some(context) = store.context(session, &self.shared.provider).await? else {
                    continue;
                };
                if context.state.get("acpSession").and_then(Value::as_str) != Some(native) {
                    continue;
                }
                self.thread(context)
                    .await
                    .restore_idle(process.clone(), note.clone())
                    .await?;
            }
            process.ready("background");
            Ok(())
        })
    }

    /// A turn the resident won't take up: cancelled in the agent, and the process's lines for the
    /// others come.
    fn let_go<'a>(&'a self, turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            if let Some(relay) = &self.relay {
                relay.drop_relayed(&turn.session, self.pending_tools);
            }
            let thread = self.threads.lock().await.get(&turn.session).cloned();
            match thread {
                Some(thread) => thread.let_go(turn.clone()).await,
                None => self.shared.let_go(&turn.session).await,
            }
        })
    }
}
