//! The resident owns one roster and serializes changes to its accounts.

use kuvo_os::timer_fires::{self, Timer};
use std::{collections::HashMap, io, sync::Arc};
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch},
    time::Instant,
};

use crate::{
    accounts::{Account, AgentKind, Provider},
    feed::Feed,
    roster::{Factory, Roster},
    runtime::{AdoptedTurn, RecoveryFailure, Runtime},
    sign_in::{Request, SignIns, Started, Status, Time},
};

type Answer<T> = oneshot::Sender<io::Result<T>>;

enum Command {
    Add(AgentKind, Option<String>, Answer<Account>),
    Rename(Provider, Option<String>, Answer<()>),
    Remove(Provider, bool, Answer<()>),
}

#[derive(Clone)]
pub struct ResidentAgents {
    commands: mpsc::Sender<Command>,
    roster: watch::Receiver<Arc<Roster>>,
    sign_ins: Arc<Mutex<SignIns>>,
    sign_in_changes: watch::Sender<u64>,
    adopted: Arc<[AdoptedTurn]>,
    feed: Feed,
    auto: crate::custom_auto::Store,
    subagents: Option<crate::custom_subagents::Source>,
}

impl ResidentAgents {
    pub async fn start(
        runtime: Runtime,
        factories: HashMap<AgentKind, Arc<dyn Factory>>,
    ) -> io::Result<(Self, Vec<RecoveryFailure>)> {
        let (roster, failures, adopted) = runtime.activate_with_turns(&factories).await?;
        let (published, updates) = watch::channel(Arc::new(roster.clone()));
        let (commands, requests) = mpsc::channel(16);
        let sign_ins = Arc::new(Mutex::new(SignIns::default()));
        let expiry = Arc::downgrade(&sign_ins);
        let (sign_in_changes, mut changes) = watch::channel(0u64);
        tokio::spawn(async move {
            loop {
                let Some(sign_ins) = expiry.upgrade() else {
                    return;
                };
                let next = {
                    let mut attempts = sign_ins.lock().await;
                    attempts.expire(Instant::now());
                    attempts.next_expiry()
                };
                drop(sign_ins);
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return; },
                    _ = async { match next {
                        Some(at) => timer_fires::sleep_until(Timer::AgentSignInExpiry, at).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        });
        let auto = runtime.auto().clone();
        tokio::spawn(run(runtime, factories, roster, published, requests));
        Ok((
            Self {
                commands,
                roster: updates,
                sign_ins,
                sign_in_changes,
                adopted: adopted.into(),
                feed: Feed::default(),
                auto,
                subagents: None,
            },
            failures,
        ))
    }

    pub fn roster(&self) -> Arc<Roster> {
        self.roster.borrow().clone()
    }

    pub fn adopted_turns(&self) -> &[AdoptedTurn] {
        &self.adopted
    }

    /// Tell clients on `feed` (the one the agents' adapters tell on).
    pub fn with_feed(mut self, feed: Feed) -> Self {
        self.feed = feed;
        self
    }

    pub fn with_subagents(mut self, source: crate::custom_subagents::Source) -> Self {
        self.subagents = Some(source);
        self
    }

    pub(crate) fn subagents(&self) -> Option<&crate::custom_subagents::Source> {
        self.subagents.as_ref()
    }

    /// What the agents tell their clients.
    pub fn feed(&self) -> &Feed {
        &self.feed
    }

    pub async fn start_sign_in(
        &self,
        provider: &Provider,
        mut request: Request,
    ) -> io::Result<Started> {
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        if request.remote && !entry.agent.remote_sign_in() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Sign in on the computer it runs on: its page comes back there.",
            ));
        }
        request.browser_return &= request.remote;
        let plan = crate::sign_in::plan_of(&request.method);
        let attempt = entry.agent.sign_in(request).await?;
        let Status::Pending { page } = attempt.status() else {
            attempt.cancel();
            return Err(io::Error::other("The sign-in is over. Start it again."));
        };
        let mut attempts = self.sign_ins.lock().await;
        let now = Instant::now();
        attempts.expire(now);
        self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
        let kind = match page.mode {
            crate::sign_in::Mode::Code => kuvo_telemetry::catalog::SignInMethod::DeviceCode,
            crate::sign_in::Mode::Auto => kuvo_telemetry::catalog::SignInMethod::Browser,
        };
        let method = crate::sign_in::Method { kind, plan };
        let id = match attempts.track(provider.clone(), attempt.clone(), now, method) {
            Ok(id) => id,
            Err(error) => {
                attempt.cancel();
                return Err(error);
            }
        };
        self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
        let completion = attempts.completion(provider, &id).expect("just tracked sign-in");
        drop(attempts);
        // The native program reports completion even if the sign-in sheet closes or the
        // client goes away. Keep the status for a later poll, but process success now.
        let entry = entry.clone();
        let auto = self.auto.clone();
        let feed = self.feed.clone();
        tokio::spawn(async move {
            let ended = tokio::select! {
                ended = attempt.terminal() => ended.ok(),
                _ = completion.stop.cancelled() => Some(attempt.status()),
            };
            if ended == Some(Status::Complete) {
                completion.processed.get_or_init(|| complete_sign_in(&entry, &auto, &feed)).await;
            }
        });
        Ok(Started {
            id,
            page,
            time: Time::now(),
        })
    }

    pub async fn sign_in_status(&self, provider: &Provider, id: &str) -> io::Result<Status> {
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        let (status, completion) = {
            let mut attempts = self.sign_ins.lock().await;
            let completion = attempts.completion(provider, id).ok_or_else(over)?;
            let status = attempts.status(provider, id, Instant::now()).ok_or_else(over)?;
            (status, completion)
        };
        self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
        if status == Status::Complete {
            completion.processed.get_or_init(|| complete_sign_in(entry, &self.auto, &self.feed)).await;
        }
        Ok(status)
    }

    pub async fn submit_code(&self, provider: &Provider, id: &str, code: String) -> io::Result<()> {
        let attempt = self
            .sign_ins
            .lock()
            .await
            .for_code(provider, id, Instant::now())?;
        attempt.submit_code(code).await
    }

    pub async fn cancel_sign_in(&self, provider: &Provider, id: &str) -> io::Result<()> {
        if self.sign_ins.lock().await.cancel(provider, id) {
            self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
            Ok(())
        } else {
            Err(over())
        }
    }

    pub async fn sign_in_with_key(&self, provider: &Provider, key: String) -> io::Result<()> {
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        let signed = entry.agent.sign_in_with_key(key.trim().into()).await;
        let method = crate::sign_in::Method { kind: kuvo_telemetry::catalog::SignInMethod::ApiKey, plan: kuvo_telemetry::catalog::Plan::ApiKey };
        let step = if signed.is_ok() { kuvo_telemetry::catalog::SignInStep::Succeeded } else { kuvo_telemetry::catalog::SignInStep::Failed };
        crate::sign_in::signed_in(provider, step, Some(method));
        signed?;
        entry.credentials_changed().await;
        self.auto.observe_sign_in(provider, entry.status(true).await.ok(), true, &self.feed).await;
        self.account_changed(provider);
        self.feed.tell_clients(provider, false);
        Ok(())
    }

    pub async fn sign_out(&self, provider: &Provider) -> io::Result<()> {
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        entry.agent.sign_out().await?;
        entry.credentials_changed().await;
        self.auto.observe_sign_in(provider, entry.status(true).await.ok(), false, &self.feed).await;
        self.account_changed(provider);
        self.feed.tell_clients(provider, true);
        crate::sign_in::signed_in(provider, kuvo_telemetry::catalog::SignInStep::SignedOut, None);
        Ok(())
    }

    pub async fn prepare_replacement(&self) -> Vec<(Provider, io::Error)> {
        let roster = self.roster();
        futures_util::future::join_all(roster.all().iter().map(|entry| async move {
            entry
                .agent
                .prepare_replacement()
                .await
                .err()
                .map(|error| (entry.account.provider(), error))
        }))
        .await
        .into_iter()
        .flatten()
        .collect()
    }

    fn account_changed(&self, provider: &Provider) {
        self.feed.account_changed(provider);
    }

    /// Sign-ins made or ended outside Kuvo are noticed from now on, until the agents stop.
    pub fn follow_sign_ins(&self) {
        tokio::spawn(crate::sign_in::outside::follow(
            self.roster.clone(),
            self.feed.clone(),
            self.auto.clone(),
        ));
    }

    pub async fn add(&self, kind: AgentKind, label: Option<String>) -> io::Result<Account> {
        let account = self.ask(|reply| Command::Add(kind, label, reply)).await?;
        self.account_changed(&account.provider());
        self.feed.tell_clients(&account.provider(), false);
        crate::turn_facts::provider_changed(kind, true);
        Ok(account)
    }

    pub async fn rename(&self, provider: Provider, label: Option<String>) -> io::Result<()> {
        self.ask(|reply| Command::Rename(provider.clone(), label, reply))
            .await?;
        self.account_changed(&provider);
        self.feed.tell_clients(&provider, false);
        Ok(())
    }

    pub async fn remove(&self, provider: Provider, only_unsigned: bool) -> io::Result<()> {
        self.ask(|reply| Command::Remove(provider.clone(), only_unsigned, reply))
            .await?;
        self.account_changed(&provider);
        self.feed.tell_clients(&provider, true);
        crate::turn_facts::provider_changed(provider.kind, false);
        Ok(())
    }

    async fn ask<T>(&self, command: impl FnOnce(Answer<T>) -> Command) -> io::Result<T> {
        let (answer, reply) = oneshot::channel();
        let stopped =
            || io::Error::new(io::ErrorKind::BrokenPipe, "The coding agents are stopping.");
        self.commands
            .send(command(answer))
            .await
            .map_err(|_| stopped())?;
        reply.await.map_err(|_| stopped())?
    }
}

async fn complete_sign_in(entry: &crate::roster::Entry, auto: &crate::custom_auto::Store, feed: &Feed) {
    let provider = entry.account.provider();
    entry.credentials_changed().await;
    auto.observe_sign_in(&provider, entry.status(true).await.ok(), true, feed).await;
    feed.account_changed(&provider);
}

async fn run(
    runtime: Runtime,
    factories: HashMap<AgentKind, Arc<dyn Factory>>,
    mut roster: Roster,
    published: watch::Sender<Arc<Roster>>,
    mut commands: mpsc::Receiver<Command>,
) {
    let accounts = runtime.accounts();
    while let Some(command) = commands.recv().await {
        match command {
            Command::Add(kind, label, reply) => {
                let result = async {
                    if !factories.contains_key(&kind) {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "That coding agent isn't available on this computer.",
                        ));
                    }
                    let account = accounts.add(kind, label).await?;
                    let result = roster.reconcile(accounts, &factories).await;
                    if let Err(error) = result {
                        let _ = accounts.remove(account.provider()).await;
                        return Err(error);
                    }
                    published.send_replace(Arc::new(roster.clone()));
                    Ok(account)
                }
                .await;
                let _ = reply.send(result);
            }
            Command::Rename(provider, label, reply) => {
                let result = async {
                    added(&roster, &provider)?;
                    accounts.rename(provider, label).await?;
                    let result = roster.reconcile(accounts, &factories).await;
                    published.send_replace(Arc::new(roster.clone()));
                    result
                }
                .await;
                let _ = reply.send(result);
            }
            Command::Remove(provider, only_unsigned, reply) => {
                let result = async {
                    // Refuse before disabling a native account or deleting its
                    // credentials if the authoritative index cannot be read.
                    accounts.all().await?;
                    let entry = added(&roster, &provider)?;
                    if only_unsigned {
                        match entry.status(true).await {
                            Ok(status) if status.signed_in => return Ok(()),
                            Ok(_) => {}
                            Err(_) => {
                                return Err(io::Error::other(
                                    "The sign-in couldn't be checked just now.",
                                ));
                            }
                        }
                    }
                    let _ = entry.agent.remove_credentials().await;
                    entry.agent.shutdown().await?;
                    let removed = accounts.remove(provider).await;
                    let result = roster.reconcile(accounts, &factories).await;
                    published.send_replace(Arc::new(roster.clone()));
                    removed.and(result)
                }
                .await;
                let _ = reply.send(result);
            }
        }
    }
    // An ordinary resident replacement drops controller ownership. Vendor
    // handles must leave their recorded holders available for adoption.
}

fn added<'a>(roster: &'a Roster, provider: &Provider) -> io::Result<&'a crate::roster::Entry> {
    let entry = lookup(roster, provider)?;
    if entry.account.id == "default" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "That's the agent's own sign-in: sign out of it where you signed in.",
        ));
    }
    Ok(entry)
}

fn lookup<'a>(roster: &'a Roster, provider: &Provider) -> io::Result<&'a crate::roster::Entry> {
    roster
        .find(provider)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No such account."))
}

fn over() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "That sign-in is over. Start it again.",
    )
}
