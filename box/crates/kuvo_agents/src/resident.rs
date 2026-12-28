//! The resident owns one roster and serializes changes to its accounts.

use kuvo_os::timer_fires::{self, Timer};
use std::{collections::HashMap, io, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    accounts::{Account, AgentKind, Provider},
    feed::Feed,
    roster::{Factory, Roster},
    runtime::{AdoptedTurn, RecoveryFailure, Runtime},
    sign_in::{Attempt, Page, Request, SignIns, Started, Status, Time, keys::{Adding, Keys, given_up}, starting::Starting},
};

pub const ACCOUNT_ALREADY_ADDED: &str = "That account is already added on this computer.";

/// How long a sign-in asked for is waited on for its page, before it's answered without one.
const ANSWERED_WITHIN: Duration = Duration::from_secs(5);
/// How long the one before it has to stop.
const TAKES_OVER: Duration = Duration::from_secs(15);

type Answer<T> = oneshot::Sender<io::Result<T>>;

enum Command {
    Arriving(Provider, Answer<()>),
    Add(AgentKind, Option<String>, Answer<Account>),
    Rename(Provider, Option<String>, Answer<()>),
    Remove(Provider, bool, Answer<()>),
    /// With the key it was made with, where it was one.
    SettleSignIn(Provider, Option<Arc<Adding>>, Answer<()>),
    CheckIdentity(Provider, String, Answer<()>),
    AbandonStage(Provider, Answer<()>),
}

#[derive(Clone)]
pub struct ResidentAgents {
    commands: mpsc::Sender<Command>,
    roster: watch::Receiver<Arc<Roster>>,
    sign_ins: Arc<Mutex<SignIns>>,
    sign_in_changes: watch::Sender<u64>,
    /// The keys being added: each given up by its cancel, or by the account's next sign-in.
    adding_keys: Keys,
    adopted: Arc<[AdoptedTurn]>,
    feed: Feed,
    subagents: Option<crate::custom_subagents::Source>,
    /// The agents removed here.
    removed: crate::removed::Removed,
    /// The box's own folder.
    home: std::path::PathBuf,
}

impl ResidentAgents {
    pub async fn start(
        runtime: Runtime,
        factories: HashMap<AgentKind, Arc<dyn Factory>>,
    ) -> io::Result<(Self, Vec<RecoveryFailure>)> {
        let (roster, failures, adopted) = runtime.activate_with_turns(&factories).await?;
        let removed = runtime.accounts().removed();
        let home = runtime.accounts().box_root().to_owned();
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
        tokio::spawn(run(runtime, factories, roster, published, requests));
        Ok((
            Self {
                commands,
                roster: updates,
                sign_ins,
                sign_in_changes,
                adding_keys: Keys::default(),
                adopted: adopted.into(),
                feed: Feed::default(),
                subagents: None,
                removed,
                home,
            },
            failures,
        ))
    }

    pub fn roster(&self) -> Arc<Roster> {
        self.roster.borrow().clone()
    }

    /// Told as accounts come and go.
    pub(crate) fn roster_changes(&self) -> watch::Receiver<Arc<Roster>> {
        self.roster.clone()
    }

    pub fn adopted_turns(&self) -> &[AdoptedTurn] {
        &self.adopted
    }

    /// Someone needs `kind`'s agent (none: any): a program of it that was found wanting is looked at
    /// again, and there again if it's whole after all.
    pub async fn look_again(&self, kind: Option<AgentKind>) -> bool {
        let back = crate::program_updates::whole::look_again(&self.home, kind).await;
        if back.is_empty() { return false; }
        for entry in self.roster().all().iter().filter(|entry| back.contains(&entry.account.kind)) {
            entry.credentials_changed().await;
            self.feed.emit("integration.updated", serde_json::json!({ "integrationID": entry.account.provider().to_string() }));
        }
        true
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
        request: Request,
    ) -> io::Result<Started> {
        let resident = self.clone();
        let provider = provider.clone();
        let (mut answer, reply) = oneshot::channel();
        tokio::spawn(async move {
            // (Whoever asked can go at any moment: then it's given up at once.)
            let started = resident.start_sign_in_owned(&provider, request, answer.closed()).await;
            if let Err(Ok(started)) = answer.send(started) {
                let _ = resident.cancel_sign_in(&provider, &started.id).await;
            }
        });
        reply.await.map_err(|_| io::Error::other("The coding agents are stopping."))?
    }

    /// The account to itself, for a sign-in or a key asked for now. One already under way is over: it was
    /// given up, or the app that began it started again and no longer knows of it.
    async fn take_over(&self, provider: &Provider, entry: &crate::roster::Entry) -> io::Result<tokio::sync::OwnedMutexGuard<()>> {
        let busy = match entry.admission() {
            Ok(gate) => return Ok(gate),
            Err(busy) => busy,
        };
        let asked = self.sign_ins.lock().await.cancel_provider(provider);
        self.adding_keys.cancel_account(&provider.to_string());
        if asked {
            self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
        }
        tokio::time::timeout(TAKES_OVER, entry.sign_in_gate.clone().lock_owned()).await.map_err(|_| busy)
    }

    async fn start_sign_in_owned(
        &self,
        provider: &Provider,
        mut request: Request,
        gone: impl Future<Output = ()>,
    ) -> io::Result<Started> {
        self.not_removed(provider.kind)?;
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        if request.remote && !entry.agent.remote_sign_in() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Sign in on the computer it runs on: its page comes back there.",
            ));
        }
        let gate = self.take_over(provider, entry).await?;
        let provisional = entry.account.pending_sign_in;
        let agent = entry.agent.clone();
        request.browser_return &= request.remote;
        let plan = crate::sign_in::plan_of(&request.method);
        let (attempt, mut refused) = Starting::begin(provider.kind.display_name(), {
            let agent = agent.clone();
            Box::pin(async move { agent.sign_in(request).await })
        });
        let method = move |page: &Page| crate::sign_in::Method {
            kind: match page.mode {
                crate::sign_in::Mode::Code => kuvo_telemetry::catalog::SignInMethod::DeviceCode,
                crate::sign_in::Mode::Auto => kuvo_telemetry::catalog::SignInMethod::Browser,
            },
            plan,
        };
        let mut attempts = self.sign_ins.lock().await;
        let now = Instant::now();
        attempts.expire(now);
        let unknown = crate::sign_in::Method { kind: kuvo_telemetry::catalog::SignInMethod::Browser, plan };
        let id = match attempts.track(provider.clone(), attempt.clone(), now, unknown) {
            Ok(id) => id,
            Err(error) => {
                attempt.cancel();
                return Err(error);
            }
        };
        self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
        // The gate protects saved accounts too: Cancel must not return while
        // their native credential writer can still outlive a subsequent Remove.
        attempts.own_cancellation(&id, now);
        let completion = attempts.completion(provider, &id).expect("just tracked sign-in");
        drop(attempts);
        let following = attempt.clone();
        // The native program reports completion even if the sign-in sheet closes or the
        // client goes away. Keep the status for a later poll, but process success now.
        let asked = provider;
        let provider = provider.clone();
        let commands = self.commands.clone();
        let feed = self.feed.clone();
        let changes = self.sign_in_changes.clone();
        let tracked = Arc::downgrade(&self.sign_ins);
        let attempt_id = id.clone();
        tokio::spawn(async move {
            // (Said once the gate is free.)
            let _over = completion.over.clone().drop_guard();
            let _gate = gate;
            let attempt = following;
            let paged = tokio::select! {
                paged = attempt.paged() => paged.as_ref().map(method),
                () = completion.stop.cancelled() => None,
            };
            if let Some(tracked) = tracked.upgrade() {
                tracked.lock().await.begun(&attempt_id, paged, Instant::now());
                changes.send_modify(|change| *change = change.wrapping_add(1));
            }
            let ended = tokio::select! {
                ended = attempt.terminal() => ended.unwrap_or_else(|_| Status::Failed { message: "The sign-in ended before it finished. Try again.".into(), reason: None }),
                _ = completion.stop.cancelled() => {
                    let cancelled = attempt.cancel_and_wait().await;
                    if let Err(error) = &cancelled {
                        eprintln!("Could not confirm cancellation of {provider} sign-in: {error}");
                    }
                    if cancelled.is_err() && provisional {
                        // A staged adapter owns no user work. If native cancel
                        // wasn't confirmed, stop its credential writer before
                        // allowing the stage to be discarded or used again.
                        if let Err(error) = agent.shutdown().await {
                            eprintln!("Stopping an unfinished sign-in: {error}");
                            // A writer we couldn't stop must not be reused or
                            // have its directory deleted under it. It stays
                            // unindexed and the next addition gets a new slot.
                            let (answer, reply) = oneshot::channel();
                            if commands.send(Command::AbandonStage(provider.clone(), answer)).await.is_ok() {
                                let _ = reply.await;
                            }
                        }
                    }
                    return;
                },
            };
            let ended = match ended {
                Status::Complete => complete_sign_in(&commands, &feed, &provider).await,
                Status::Pending { .. } => return,
                status => status,
            };
            if ended == Status::Complete {
                // A newly added account is only probed after its identity was accepted and
                // its directory committed. Reserve the catalog generation before releasing
                // the credential gate, but let the read-only probe finish independently.
                agent.discover_signed_in_models().await;
            }
            let step = if ended == Status::Complete { kuvo_telemetry::catalog::SignInStep::Succeeded } else { kuvo_telemetry::catalog::SignInStep::Failed };
            if paged.is_some() {
                crate::sign_in::signed_in(&provider, step, paged);
            }
            if ended == Status::Complete {
                crate::turn_facts::provider_changed(provider.kind, true);
            }
            drop(_gate);
            let _ = completion.outcome.set(ended);
            if let Some(tracked) = tracked.upgrade() {
                tracked.lock().await.release_attempt(&provider, &attempt_id);
            }
        });
        // Most have their page in a moment. It's answered without one as soon as it takes longer.
        tokio::select! {
            () = attempt.shown() => {}
            () = tokio::time::sleep(ANSWERED_WITHIN) => {}
            () = gone => {}
        }
        if let Ok(error) = refused.try_recv() {
            self.sign_ins.lock().await.cancel(asked, &id);
            return Err(error);
        }
        let page = match attempt.status() {
            Status::Pending { page } => Page { message: None, ..page },
            // (Its status says how it ended.)
            _ => Page { url: String::new(), instructions: String::new(), mode: crate::sign_in::Mode::Auto, accepts_code: false, user_code: None, message: None },
        };
        Ok(Started {
            id,
            page,
            time: Time::now(),
        })
    }

    /// Subscribe before returning the page. The screen may consume the
    /// answer as soon as it gets the attempt ID.
    pub async fn follow_sign_in(&self, provider: &Provider, id: &str) -> impl Future<Output = bool> + Send + use<> {
        let completion = self.sign_ins.lock().await.completion(provider, id);
        async move {
            let Some(completion) = completion else { return false };
            completion.result().await == Status::Complete
        }
    }

    pub async fn sign_in_status(&self, provider: &Provider, id: &str) -> io::Result<Status> {
        let (status, completion) = {
            let mut attempts = self.sign_ins.lock().await;
            let completion = attempts.completion(provider, id).ok_or_else(over)?;
            let status = attempts.observed(provider, id, Instant::now()).ok_or_else(over)?;
            (status, completion)
        };
        if status == Status::Expired {
            return Ok(status);
        }
        let settled = completion.outcome.get().cloned();
        let outcome = if let Some(settled) = settled {
            settled
        } else if matches!(status, Status::Pending { .. }) {
            return Ok(status);
        } else {
            completion.result().await
        };
        if outcome == Status::Complete {
            self.sign_ins.lock().await.consume_result(provider, id);
        }
        Ok(outcome)
    }

    pub async fn submit_code(&self, provider: &Provider, id: &str, code: String) -> io::Result<()> {
        let attempt = self
            .sign_ins
            .lock()
            .await
            .for_code(provider, id, Instant::now())?;
        attempt.submit_code(code).await
    }

    /// `id`: a sign-in's, or the name its client gave a key it adds.
    pub async fn cancel_sign_in(&self, provider: &Provider, id: &str) -> io::Result<()> {
        if let Some(over) = self.adding_keys.cancel(&provider.to_string(), id) {
            over.cancelled().await;
            return Ok(());
        }
        let completion = {
            let mut attempts = self.sign_ins.lock().await;
            let completion = attempts.completion(provider, id).ok_or_else(over)?;
            attempts.cancel(provider, id);
            completion
        };
        self.sign_in_changes.send_modify(|change| *change = change.wrapping_add(1));
        // (This one's end, not the account's gate: the next sign-in can have that already.)
        completion.over.cancelled().await;
        Ok(())
    }

    /// `attempt`: the name its client gave it, to give it up by (`cancel_sign_in`).
    pub async fn sign_in_with_key(&self, provider: &Provider, key: String, attempt: Option<String>) -> io::Result<()> {
        self.not_removed(provider.kind)?;
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        let gate = self.take_over(provider, entry).await?;
        let provisional = entry.account.pending_sign_in;
        let agent = entry.agent.clone();
        let provider = provider.clone();
        let commands = self.commands.clone();
        let feed = self.feed.clone();
        let adding = Arc::new(self.adding_keys.begin(&provider.to_string(), attempt));
        // The caller may close its sheet after the native key is saved. The
        // resident still owns the operation through account settlement.
        tokio::spawn(async move {
            // (Over once the gate is free.)
            let adding = adding;
            let _gate = gate;
            let method = crate::sign_in::Method { kind: kuvo_telemetry::catalog::SignInMethod::ApiKey, plan: kuvo_telemetry::catalog::Plan::ApiKey };
            let signed = async {
                adding.until_saved(async {
                    let identity = if provisional { agent.key_identity(key.trim()).await } else { None };
                    if let Some(identity) = identity {
                        let (answer, reply) = oneshot::channel();
                        commands.send(Command::CheckIdentity(provider.clone(), identity, answer)).await
                            .map_err(|_| io::Error::other("The coding agents are stopping."))?;
                        let checked = reply.await.map_err(|_| io::Error::other("The coding agents are stopping."))?;
                        if checked.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists) {
                            feed.account_changed(&provider);
                            feed.tell_clients(&provider, true);
                        }
                        checked?;
                    }
                    agent.sign_in_with_key(key.trim().into()).await
                }).await?;
                settle_sign_in(&commands, &feed, &provider, Some(adding.clone())).await
            }.await;
            if signed.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::Interrupted) && adding.stop().is_cancelled() {
                return signed;
            }
            let step = if signed.is_ok() { kuvo_telemetry::catalog::SignInStep::Succeeded } else { kuvo_telemetry::catalog::SignInStep::Failed };
            crate::sign_in::signed_in(&provider, step, Some(method));
            signed?;
            crate::turn_facts::provider_changed(provider.kind, true);
            feed.tell_clients(&provider, false);
            Ok(())
        }).await?
    }

    pub async fn sign_out(&self, provider: &Provider) -> io::Result<()> {
        let roster = self.roster();
        let entry = lookup(&roster, provider)?;
        let _gate = entry.admission()?;
        if entry.account.pending_sign_in {
            self.ask(|reply| Command::Remove(provider.clone(), false, reply)).await?;
            self.account_changed(provider);
            self.feed.tell_clients(provider, true);
            return Ok(());
        }
        entry.agent.sign_out().await?;
        kuvo_store::plan_refusal::set(&self.home.join("run"), &provider.to_string(), false);
        entry.credentials_changed().await;
        self.account_changed(provider);
        self.feed.tell_clients(provider, true);
        crate::sign_in::signed_in(provider, kuvo_telemetry::catalog::SignInStep::SignedOut, None);
        crate::turn_facts::provider_changed(provider.kind, false);
        Ok(())
    }

    pub async fn prepare_replacement(&self) -> Vec<(Provider, io::Error)> {
        let prepare = |entries: Vec<crate::roster::Entry>| async move {
            futures_util::future::join_all(entries.iter().map(|entry| async move {
                entry.agent.prepare_replacement().await.err()
                    .map(|error| (entry.account.provider(), error))
            })).await.into_iter().flatten().collect::<Vec<_>>()
        };
        // (The signed-in agents' parts at once, never behind a sign-in let go of: OpenCode leaves
        // its turns for the next box first, before the box stops waiting.)
        let ready = self.roster().all().iter()
            .filter(|entry| !entry.account.pending_sign_in).cloned().collect::<Vec<_>>();
        let known = ready.iter().map(|entry| entry.account.provider()).collect::<Vec<_>>();
        let (mut failures, prepared) = tokio::join!(self.let_go_of_sign_ins(), prepare(ready));
        failures.extend(prepared);
        // (And those whose sign-in finished meanwhile.)
        let signed = self.roster().all().iter()
            .filter(|entry| !entry.account.pending_sign_in && !known.contains(&entry.account.provider()))
            .cloned().collect::<Vec<_>>();
        failures.extend(prepare(signed).await);
        failures
    }

    /// The sign-ins under way, let go of as the box makes way.
    async fn let_go_of_sign_ins(&self) -> Vec<(Provider, io::Error)> {
        let mut failures = Vec::new();
        for entry in self.roster().all().iter().filter(|entry| entry.account.pending_sign_in) {
            let provider = entry.account.provider();
            let _gate = self.quiesce_stage(entry).await;
            if self.roster().find(&provider).is_some_and(|entry| entry.account.pending_sign_in)
                && let Err(error) = self.ask(|reply| Command::Remove(provider.clone(), false, reply)).await
            {
                failures.push((provider, error));
            }
        }
        failures
    }

    /// Cancellation can race the initial native start, before the attempt ID
    /// is published. Follow its notifications until the actual writer is idle.
    async fn quiesce_stage(&self, entry: &crate::roster::Entry) -> tokio::sync::OwnedMutexGuard<()> {
        let provider = entry.account.provider();
        let mut changes = self.sign_in_changes.subscribe();
        loop {
            self.sign_ins.lock().await.cancel_provider(&provider);
            tokio::select! {
                gate = entry.sign_in_gate.clone().lock_owned() => return gate,
                _ = changes.changed() => {}
            }
        }
    }

    fn account_changed(&self, provider: &Provider) {
        self.feed.account_changed(provider);
    }

    /// Sign-ins made or ended outside Kuvo are noticed from now on, until the agents stop.
    pub fn follow_sign_ins(&self) {
        tokio::spawn(crate::sign_in::outside::follow(
            self.home.join("run"),
            self.roster.clone(),
            self.feed.clone(),
        ));
    }

    pub(crate) async fn arriving_account(&self, provider: Provider) -> io::Result<()> {
        self.not_removed(provider.kind)?;
        self.ask(|reply| Command::Arriving(provider.clone(), reply)).await?;
        self.account_changed(&provider);
        self.feed.tell_clients(&provider, false);
        Ok(())
    }

    pub async fn add(&self, kind: AgentKind, label: Option<String>) -> io::Result<Account> {
        self.not_removed(kind)?;
        let account = self.ask(|reply| Command::Add(kind, label, reply)).await?;
        self.account_changed(&account.provider());
        self.feed.tell_clients(&account.provider(), false);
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
        // An agent's own account: the agent itself, from this computer.
        if provider.account == "default" && !only_unsigned {
            return self.remove_agent(provider.kind).await;
        }
        self.remove_account(provider, only_unsigned).await
    }

    /// The agents removed here.
    pub fn removed(&self) -> &crate::removed::Removed {
        &self.removed
    }

    /// `kind` taken out of Kuvo on this computer: off Accounts and the model picker until it's
    /// added back, what runs on it let go, and Kuvo's own copies of it (leased versions,
    /// runtime packages) gone. Its conversations stay, to read. What works without Kuvo
    /// stays: its program on the computer's PATH (even one Kuvo's Install put there) and its
    /// own sign-in, which the terminal shares. Kuvo never signs an agent out here; accounts
    /// you added stay too, hidden with it, and come back when it's added back.
    pub async fn remove_agent(&self, kind: AgentKind) -> io::Result<()> {
        let name = kind.display_name();
        let said = |error: io::Error| io::Error::new(error.kind(), format!("{name} couldn’t be removed: {error}"));
        let roster = self.roster();
        let own_provider = Provider { kind, account: "default".into() };
        let own = lookup(&roster, &own_provider)?;
        // (Never while one of its sign-ins is under way.)
        let gate = own.admission().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("Finish or cancel signing in to {name} first.")))?;
        // What runs on it stops: its conversations' processes let go (they stay, to read).
        for entry in roster.all().iter().filter(|entry| entry.account.kind == kind) {
            if let Ok(sessions) = entry.agent.open_sessions().await {
                for session in sessions {
                    let _ = entry.agent.close_thread(&session).await;
                }
            }
        }
        let (removed, home) = (self.removed.clone(), self.home.clone());
        tokio::task::spawn_blocking(move || {
            crate::program_updates::store::forget_program(&home, kind.name());
            crate::removed::EarlyVersions::of(&home).keep_from(kind, false)?;
            crate::runtime_packages::forget_agent(&home.join("agents/runtime"), kind.name())?;
            removed.set(kind, true)
        })
        .await
        .map_err(io::Error::other)?
        .map_err(said)?;
        drop(gate);
        own.credentials_changed().await;
        for entry in roster.all().iter().filter(|entry| entry.account.kind == kind) {
            self.account_changed(&entry.account.provider());
            self.feed.tell_clients(&entry.account.provider(), true);
        }
        crate::turn_facts::provider_changed(kind, false);
        Ok(())
    }

    /// One removed from this computer takes no account or sign-in until it's added back.
    fn not_removed(&self, kind: AgentKind) -> io::Result<()> {
        match self.removed.has(kind) {
            true => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} was removed from this computer: add it back in Accounts first.", kind.display_name()))),
            false => Ok(()),
        }
    }

    /// `kind`, removed before, back on Accounts and the model picker.
    pub fn add_back(&self, kind: AgentKind) -> io::Result<()> {
        if !self.removed.has(kind) {
            return Ok(());
        }
        self.removed.set(kind, false)?;
        let own = Provider { kind, account: "default".into() };
        self.account_changed(&own);
        self.feed.tell_clients(&own, true);
        crate::turn_facts::provider_changed(kind, true);
        Ok(())
    }

    async fn remove_account(&self, provider: Provider, only_unsigned: bool) -> io::Result<()> {
        let roster = self.roster();
        let Some(entry) = roster.find(&provider) else {
            return if only_unsigned { Ok(()) } else { Err(io::Error::new(io::ErrorKind::NotFound, "No such account.")) };
        };
        let _gate = if only_unsigned && entry.account.pending_sign_in {
            self.adding_keys.cancel_account(&provider.to_string());
            self.quiesce_stage(entry).await
        } else {
            entry.admission()?
        };
        if only_unsigned && self.roster().find(&provider).is_none() {
            return Ok(());
        }
        self.ask(|reply| Command::Remove(provider.clone(), only_unsigned, reply))
            .await?;
        self.account_changed(&provider);
        self.feed.tell_clients(&provider, true);
        // An unfinished added account was never connected, so dropping it is no disconnect.
        if !only_unsigned {
            crate::turn_facts::provider_changed(provider.kind, false);
        }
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

async fn settle_sign_in(commands: &mpsc::Sender<Command>, feed: &Feed, provider: &Provider, key: Option<Arc<Adding>>) -> io::Result<()> {
    let (answer, reply) = oneshot::channel();
    let stopped = || io::Error::new(io::ErrorKind::BrokenPipe, "The coding agents are stopping.");
    commands.send(Command::SettleSignIn(provider.clone(), key, answer)).await.map_err(|_| stopped())?;
    let settled = reply.await.map_err(|_| stopped())?;
    feed.account_changed(provider);
    if settled.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists) {
        feed.tell_clients(provider, true);
    }
    settled
}

async fn complete_sign_in(commands: &mpsc::Sender<Command>, feed: &Feed, provider: &Provider) -> Status {
    match settle_sign_in(commands, feed, provider, None).await {
        Ok(()) => Status::Complete,
        Err(error) => Status::Failed { message: error.to_string(), reason: None },
    }
}

async fn run(
    runtime: Runtime,
    factories: HashMap<AgentKind, Arc<dyn Factory>>,
    mut roster: Roster,
    published: watch::Sender<Arc<Roster>>,
    mut commands: mpsc::Receiver<Command>,
) {
    let accounts = runtime.accounts();
    let mut staged = Vec::<Account>::new();
    while let Some(command) = commands.recv().await {
        match command {
            Command::Arriving(provider, reply) => {
                let result = async {
                    if roster.find(&provider).is_some() { return Ok(()); }
                    if !factories.contains_key(&provider.kind) { return Err(io::ErrorKind::Unsupported.into()); }
                    let account = accounts.add_slot(provider.kind, provider.account, None).await?;
                    if let Err(error) = roster.reconcile_staged(accounts, &factories, &staged).await {
                        let _ = accounts.remove(account.provider()).await;
                        return Err(error);
                    }
                    published.send_replace(Arc::new(roster.clone()));
                    Ok(())
                }.await;
                let _ = reply.send(result);
            }
            Command::Add(kind, label, reply) => {
                let result = async {
                    if !factories.contains_key(&kind) {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "That coding agent isn't available on this computer.",
                        ));
                    }
                    // These agents do not expose an identity that can safely
                    // be compared, and keep their existing account flow.
                    let provisional = !matches!(kind, AgentKind::Antigravity | AgentKind::OpenCode);
                    let account = if provisional {
                        let account = accounts.stage(kind, label).await?;
                        staged.push(account.clone());
                        account
                    } else {
                        accounts.add(kind, label).await?
                    };
                    if let Err(error) = roster.reconcile_staged(accounts, &factories, &staged).await {
                        if provisional {
                            staged.retain(|each| each.provider() != account.provider());
                            let _ = accounts.discard_staged(account).await;
                        } else {
                            let _ = accounts.remove(account.provider()).await;
                        }
                        return Err(error);
                    }
                    // If an adapter is already signed in when created, treat
                    // that as its first sign-in, not an unfinished placeholder.
                    if provisional && lookup(&roster, &account.provider())?.status(true).await
                        .is_ok_and(|status| status.signed_in && !status.unchecked)
                    {
                        settle_stage(accounts, &factories, &mut roster, &published, &mut staged, &account.provider(), None).await?;
                    }
                    published.send_replace(Arc::new(roster.clone()));
                    Ok(account)
                }.await;
                let _ = reply.send(result);
            }
            Command::Rename(provider, label, reply) => {
                let result = async {
                    added(&roster, &provider)?;
                    if let Some(account) = staged.iter_mut().find(|account| account.provider() == provider) {
                        account.label = label.map(|label| label.trim().to_owned()).filter(|label| !label.is_empty());
                    } else {
                        accounts.rename(provider, label).await?;
                    }
                    let result = roster.reconcile_staged(accounts, &factories, &staged).await;
                    published.send_replace(Arc::new(roster.clone()));
                    result
                }.await;
                let _ = reply.send(result);
            }
            Command::CheckIdentity(provider, identity, reply) => {
                let result = async {
                    if staged.iter().any(|account| account.provider() == provider)
                        && duplicate_identity(&roster, provider.kind, Some(&provider), &identity).await
                    {
                        return Err(already_added());
                    }
                    Ok(())
                }.await;
                let _ = reply.send(result);
            }
            Command::AbandonStage(provider, reply) => {
                staged.retain(|account| account.provider() != provider);
                let result = roster.reconcile_staged(accounts, &factories, &staged).await;
                published.send_replace(Arc::new(roster.clone()));
                let _ = reply.send(result);
            }
            Command::SettleSignIn(provider, key, reply) => {
                let result = settle_stage(accounts, &factories, &mut roster, &published, &mut staged, &provider, key.as_ref().map(|key| key.stop())).await;
                if result.is_ok() {
                    kuvo_store::plan_refusal::set(&accounts.box_root().join("run"), &provider.to_string(), false);
                }
                let _ = reply.send(result);
            }
            Command::Remove(provider, only_unsigned, reply) => {
                let result = async {
                    if staged.iter().any(|account| account.provider() == provider) {
                        // An uncommitted slot has no account record or usable
                        // conversation yet. Discard only that local stage.
                        return discard_stage(accounts, &factories, &mut roster, &published, &mut staged, &provider).await;
                    }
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
                    let result = roster.reconcile_staged(accounts, &factories, &staged).await;
                    published.send_replace(Arc::new(roster.clone()));
                    removed.and(result)
                }.await;
                let _ = reply.send(result);
            }
        }
    }
    // Only uncommitted sign-in stages are disposable. An ordinary resident
    // replacement leaves confirmed account holders available for adoption.
    for account in staged {
        if let Some(entry) = roster.find(&account.provider()) {
            let _ = entry.agent.shutdown().await;
        }
        let _ = accounts.discard_staged(account).await;
    }
}

fn already_added() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, ACCOUNT_ALREADY_ADDED)
}

async fn duplicate_identity(roster: &Roster, kind: AgentKind, except: Option<&Provider>, identity: &str) -> bool {
    let others = roster.all().iter().filter(|other| {
        other.account.kind == kind
            && except != Some(&other.account.provider())
            && !other.account.pending_sign_in
    }).map(|other| other.agent.account_identity());
    futures_util::future::join_all(others).await.iter().any(|other| other.as_deref() == Some(identity))
}

async fn settle_stage(
    accounts: &crate::accounts::Accounts,
    factories: &HashMap<AgentKind, Arc<dyn Factory>>,
    roster: &mut Roster,
    published: &watch::Sender<Arc<Roster>>,
    staged: &mut Vec<Account>,
    provider: &Provider,
    given_up_by: Option<&CancellationToken>,
) -> io::Result<()> {
    let entry = lookup(roster, provider)?;
    entry.credentials_changed().await;
    let Some(index) = staged.iter().position(|account| account.provider() == *provider) else {
        return Ok(());
    };
    // Native browser sign-ins learn their identity only after signing in to
    // their staged folder. Its account record has not yet been written.
    let already = async {
        let Some(identity) = entry.agent.account_identity().await else { return false };
        duplicate_identity(roster, provider.kind, Some(provider), &identity).await
            && entry.agent.account_identity().await.as_ref() == Some(&identity)
    };
    let already = match given_up_by {
        Some(stop) => stop.run_until_cancelled(already).await.unwrap_or(false),
        None => already.await,
    };
    if given_up_by.is_some_and(CancellationToken::is_cancelled) {
        // Its key is in the staged folder alone: gone again, and nothing was added.
        entry.agent.remove_credentials().await?;
        entry.credentials_changed().await;
        return Err(given_up());
    }
    if already {
        discard_stage(accounts, factories, roster, published, staged, provider).await?;
        return Err(already_added());
    }
    let committed = accounts.commit_staged(staged[index].clone()).await;
    // A durable write may return an error after publishing its record. If it
    // did, the saved account must not be mistaken for a disposable stage.
    if committed.is_ok() || accounts.all().await.is_ok_and(|rows| rows.iter().any(|row| row.provider() == *provider)) {
        staged.remove(index);
    }
    let reconciled = roster.reconcile_staged(accounts, factories, staged).await;
    published.send_replace(Arc::new(roster.clone()));
    committed.and(reconciled)
}

async fn discard_stage(
    accounts: &crate::accounts::Accounts,
    factories: &HashMap<AgentKind, Arc<dyn Factory>>,
    roster: &mut Roster,
    published: &watch::Sender<Arc<Roster>>,
    staged: &mut Vec<Account>,
    provider: &Provider,
) -> io::Result<()> {
    let index = staged.iter().position(|account| account.provider() == *provider)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "That sign-in is over."))?;
    lookup(roster, provider)?.agent.shutdown().await?;
    let discarded = accounts.discard_staged(staged.remove(index)).await;
    let reconciled = roster.reconcile_staged(accounts, factories, staged).await;
    published.send_replace(Arc::new(roster.clone()));
    discarded.and(reconciled)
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
