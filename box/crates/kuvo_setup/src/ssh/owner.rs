//! The owner of an SSH add: its steps, jobs and what it reports.
use super::*;

pub(super) struct Owner {
    pub(super) active: Vec<Active>,
    pub(super) finished: VecDeque<Attempt>,
    pub(super) files: Files,
    pub(super) setup: SetupHandle,
    pub(super) changed: watch::Sender<Vec<Attempt>>,
    pub(super) asks: u64,
    pub(super) reservations: Arc<Mutex<HashSet<String>>>,
}

impl Owner {
    pub(super) async fn run(mut self, mut incoming: mpsc::Receiver<Message>, out: mpsc::WeakSender<Message>) {
        while let Some(message) = incoming.recv().await {
            match message {
                Message::Client(change, reply) => {
                    let result = self.change(change, &out);
                    self.publish();
                    let _ = reply.send(result);
                }
                Message::Job(id, progress) => {
                    self.progress(&id, progress);
                    self.publish();
                }
            }
        }
    }

    pub(super) fn snapshot(&self) -> Vec<Attempt> {
        self.active
            .iter()
            .rev()
            .map(|attempt| attempt.seen.clone())
            .chain(self.finished.iter().cloned())
            .collect()
    }

    pub(super) fn publish(&self) {
        let next = self.snapshot();
        if let Err(error) = self.files.write("run/adding.json", &next) {
            eprintln!("saving SSH attempts: {error}");
        }
        self.changed.send_replace(next);
    }

    pub(super) fn spawn(
        &mut self,
        seen: Attempt,
        by: Submitter,
        windows: WindowsMode,
        out: &mpsc::WeakSender<Message>,
        work: Work,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        let (ended, done) = watch::channel(());
        let selection = match &work {
            Work::Add(_, _, selection) => Some(selection.ssh_hash()),
            Work::Uninstall(_, _) => None,
        };
        self.active.push(Active {
            seen: seen.clone(),
            selection,
            stop: stop.clone(),
            answer: None,
            done,
            committed: false,
        });
        let job = Job {
            id: seen.id,
            messages: out.clone(),
            stop,
            files: self.files.clone(),
            setup: self.setup.clone(),
            by,
            windows,
            reservations: self.reservations.clone(),
            steps: Default::default(),
        };
        tokio::spawn(async move {
            let result = match work {
                Work::Add(destination, revisions, selection) => {
                    let began = std::time::Instant::now();
                    let added = job.add(destination, revisions, selection).await;
                    let steps = job.steps.lock().map(|steps| steps.clone()).unwrap_or_default();
                    added_computer(began, &steps, added.as_ref().err());
                    added
                }
                Work::Uninstall(target, after) => {
                    if let Some(mut after) = after {
                        let _ = after.changed().await;
                    }
                    uninstall::run(&job, target).await
                }
            };
            let _ = job.send(Progress::Done(result)).await;
            drop(ended);
        });
    }

    pub(super) fn change(&mut self, change: Change, out: &mpsc::WeakSender<Message>) -> Result<Value, Denied> {
        match change {
            Change::Start(destination, by, windows, selection) => {
                if let Some(now) = self
                    .active
                    .iter()
                    .rev()
                    .find(|now| now.seen.destination == destination.as_str())
                {
                    if now.seen.kind == "uninstall" {
                        return Err(refuse(
                            409,
                            format!(
                                "Kuvo Code is being uninstalled from {} now. Add it again once that’s done.",
                                now.seen.name
                            ),
                        ));
                    }
                    if now
                        .selection
                        .is_some_and(|saved| saved != selection.ssh_hash())
                    {
                        return Err(refuse(
                            409,
                            "An add with a different choice of sign-ins and keys is already in progress for this computer.",
                        ));
                    }
                    return Ok(json!({"try": now.seen}));
                }
                let id = format!(
                    "add_{}",
                    hex::encode(crate::random::<12>().map_err(|_| unavailable())?)
                );
                let mut seen = Attempt::new(id, &destination);
                seen.credentials = self
                    .finished
                    .iter()
                    .find(|attempt| {
                        attempt.kind == "add"
                            && attempt.state == State::Failed
                            && attempt.destination == destination.as_str()
                    })
                    .and_then(|attempt| attempt.credentials.clone())
                    .or_else(|| Some(selection.ids().to_vec()));
                let revisions = self
                    .files
                    .read::<crate::model::Link>(crate::actor::LINK)
                    .ok()
                    .flatten()
                    .and_then(|link| link.member_list().ok())
                    .and_then(|mut roster| roster.extra.remove("removalRevisions"))
                    .and_then(|revisions| serde_json::from_value(revisions).ok())
                    .unwrap_or_default();
                self.spawn(
                    seen.clone(),
                    by,
                    windows,
                    out,
                    Work::Add(destination, revisions, selection),
                );
                Ok(json!({"try": seen}))
            }
            Change::Uninstall(target, by) => {
                let mut after = None;
                if let Some(now) = self
                    .active
                    .iter_mut()
                    .rev()
                    .find(|now| now.seen.destination == target.destination.as_str())
                {
                    if now.seen.kind == "uninstall" {
                        return Ok(json!({"try": now.seen}));
                    }
                    now.cancel();
                    after = Some(now.done.clone());
                }
                let id = format!(
                    "add_{}",
                    hex::encode(crate::random::<12>().map_err(|_| unavailable())?)
                );
                let seen = Attempt::uninstall(id, &target);
                self.spawn(
                    seen.clone(),
                    by,
                    WindowsMode::Wsl,
                    out,
                    Work::Uninstall(target, after),
                );
                Ok(json!({"try": seen}))
            }
            Change::Answer(id, input) => {
                let now = self
                    .active
                    .iter_mut()
                    .find(|now| now.seen.id == id)
                    .filter(|now| {
                        now.seen.state == State::Asking
                            && now.seen.question.as_ref().is_some_and(|question| {
                                question["at"].as_u64().is_some()
                                    && question["at"].as_u64() == input["at"].as_u64()
                                    && input["answer"].as_str().is_some_and(|id| {
                                        question["answers"].as_array().is_some_and(|answers| {
                                            answers.iter().any(|answer| answer["id"] == id)
                                        })
                                    })
                            })
                    })
                    .ok_or_else(|| refuse(409, "It isn’t asking that now."))?;
                now.seen.question = None;
                if input["answer"] != "cancel" {
                    if let Some(answer) = now.answer.take() {
                        let _ = answer.send(());
                    }
                    now.seen.state = State::Working;
                } else {
                    now.cancel();
                }
                Ok(json!({"try": now.seen}))
            }
            Change::Cancel(id) => {
                if let Some(now) = self.active.iter_mut().find(|now| now.seen.id == id) {
                    now.cancel();
                } else if let Some(index) = self.finished.iter().position(|seen| seen.id == id) {
                    self.finished.remove(index);
                } else {
                    return Err(refuse(404, "There’s no such try."));
                }
                Ok(json!({}))
            }
        }
    }

    pub(super) fn progress(&mut self, id: &str, progress: Progress) {
        let Some(index) = self.active.iter().position(|now| now.seen.id == id) else {
            return;
        };
        let now = &mut self.active[index];
        if now.stop.load(Ordering::Acquire)
            && !matches!(
                progress,
                Progress::Done(_) | Progress::UninstallCommitted(_)
            )
        {
            return;
        }
        match progress {
            Progress::Name(name) => {
                now.seen.title = format!("Adding {name}…");
                now.seen.name = name;
            }
            Progress::ChosenCredentials(ids) => now.seen.credentials = Some(ids),
            Progress::Step(id, state, detail) => {
                for step in &mut now.seen.steps {
                    if step.id == id {
                        step.state = state;
                        step.detail = (!detail.is_empty()).then(|| detail.clone());
                    } else if step.state == StepState::Now {
                        step.state = StepState::Done;
                    }
                }
            }
            Progress::HostKey(keys, changed, answer) => {
                self.asks += 1;
                let here = local_name(&self.setup);
                let name = &now.seen.name;
                let mut facts = vec![json!({"label": "Address", "value": now.seen.destination})];
                facts.extend(
                    keys.iter()
                        .find(|key| key.kind == "ED25519")
                        .or_else(|| keys.first())
                        .map(|key| {
                            json!({"label": format!("Fingerprint ({})", key.kind),
                    "value": key.fingerprint, "code": true})
                        }),
                );
                let (id, title, message, label, kind) = if changed {
                    ("hostKeyChanged", format!("{name}’s host key changed"),
                     "It isn’t the key you trusted when you added it. If you expect that (it was reinstalled, say), trust the new one. If not, someone may be intercepting the connection: cancel.".to_owned(),
                     "Trust New Key", "danger")
                } else {
                    (
                        "hostKey",
                        format!("Is this {name}?"),
                        format!(
                            "{here} hasn’t connected to {name} before. Trust it only if this fingerprint is {name}’s own: its host’s console shows it, or ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub run on {name}."
                        ),
                        "Trust",
                        "primary",
                    )
                };
                now.seen.question = Some(json!({
                    "id": id, "title": title, "message": message,
                    "at": self.asks, "facts": facts,
                    "answers": [{"id":"cancel","label":"Cancel","kind":"plain"},{"id":"trust","label":label,"kind":kind}],
                }));
                now.seen.state = State::Asking;
                now.answer = Some(answer);
            }
            Progress::RecoverAccount(name, answer) => {
                self.asks += 1;
                now.seen.question = Some(json!({
                    "id": "recoverAccount", "title": format!("Continue adding {name}?"),
                    "message": format!("An earlier attempt to add {name} didn't finish, and it's no longer running. Kuvo can clear it and start again."),
                    "at": self.asks, "facts": [],
                    "answers": [{"id":"cancel","label":"Cancel","kind":"plain"},{"id":"recover","label":"Clear and Continue","kind":"primary"}],
                }));
                now.seen.state = State::Asking;
                now.answer = Some(answer);
            }
            Progress::UninstallCommitted(save) => {
                now.committed = true;
                now.stop.store(false, Ordering::Release);
                now.seen.save = save;
                now.seen.state = State::Working;
                now.seen.title = format!("Uninstalling Kuvo Code from {}…", now.seen.name);
            }
            Progress::Done(result) => {
                let mut now = self.active.remove(index);
                if now.stop.load(Ordering::Acquire)
                    && result
                        .as_ref()
                        .is_err_and(|error| matches!(error.outcome, FailureOutcome::Operation))
                {
                    return;
                }
                match result {
                    Ok(completed) => {
                        now.seen.state = State::Done;
                        now.seen.question = None;
                        now.seen.computer = match completed {
                            Completed::Known(computer) => {
                                now.seen.known = true;
                                now.seen.name.clone_from(&computer.name);
                                now.seen.title = format!(
                                    "{} is {}, already one of your computers",
                                    now.seen.destination, computer.name
                                );
                                Some(computer)
                            }
                            Completed::New(computer) => {
                                now.seen.name.clone_from(&computer.name);
                                now.seen.title =
                                    format!("{} is one of your computers", now.seen.name);
                                Some(computer)
                            }
                            Completed::Uninstalled => {
                                now.seen.title =
                                    format!("{} no longer has Kuvo Code running", now.seen.name);
                                None
                            }
                        };
                        for step in &mut now.seen.steps {
                            if step.state == StepState::Now || now.seen.kind == "add" {
                                step.state = StepState::Done;
                            }
                        }
                    }
                    Err(message) => now.seen.fail(message),
                }
                self.finished.retain(|other| {
                    other.destination != now.seen.destination || other.kind != now.seen.kind
                });
                self.finished.push_front(now.seen.clone());
                self.finished.truncate(8);
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Job {
    pub(super) id: String,
    pub(super) messages: mpsc::WeakSender<Message>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) setup: SetupHandle,
    pub(super) files: Files,
    pub(super) by: Submitter,
    pub(super) windows: WindowsMode,
    pub(super) reservations: Arc<Mutex<HashSet<String>>>,
    /// When each step began, for analytics' step timings.
    pub(super) steps: Arc<std::sync::Mutex<Vec<(&'static str, std::time::Instant)>>>,
}

impl Job {
    pub(super) async fn send(&self, progress: Progress) -> Result<(), String> {
        let queue = self
            .messages
            .upgrade()
            .ok_or_else(|| "The Add was stopped.".to_owned())?;
        queue
            .send(Message::Job(self.id.clone(), progress))
            .await
            .map_err(|_| "The Add was stopped.".to_owned())
    }

    pub(super) async fn step(&self, id: &'static str, state: StepState, detail: &str) -> Result<(), String> {
        if self.stop.load(Ordering::Acquire) {
            return Err("The Add was stopped.".into());
        }
        if let Ok(mut steps) = self.steps.lock() {
            steps.push((id, std::time::Instant::now()));
        }
        self.send(Progress::Step(id, state, detail.into())).await
    }

    pub(super) async fn admit(&self) -> Result<(), String> {
        let reply = self
            .setup
            .request_command(Command::SshAdmission(self.by.clone()))
            .await
            .map_err(|error| error.to_string())?;
        if self.stop.load(Ordering::Acquire) {
            return Err("The Add was stopped.".into());
        }
        match reply.status {
            200 => Ok(()),
            403 => Err(
                "The device that started this add is no longer paired. Start a new add from one of your devices."
                    .into(),
            ),
            _ => Err(reply.value["message"]
                .as_str()
                .unwrap_or("The Add was stopped.")
                .into()),
        }
    }

    pub(super) async fn add(
        &self,
        destination: Address,
        revisions: RemovalRevisions,
        selection: Selection,
    ) -> Result<Completed, AddError> {
        let name = preferences::truncate(destination.as_str(), 100);
        self.step("checking", StepState::Now, &format!("Connecting to {name}"))
            .await?;
        let remote = Destination::inspect(self, destination.clone(), &name).await?;
        self.admit().await?;
        let mut account = remote.reserve(self).await?;
        let result = self
            .add_at(
                &remote,
                &destination,
                account.as_mut(),
                revisions,
                &selection,
            )
            .await;
        if let Some(account) = account
            && let Err(message) = account.release(result.as_ref().err()).await
        {
            return Err(AddError {
                title: None,
                message,
                outcome: FailureOutcome::ReservationCleanup(result.ok()),
                again: true,
            });
        }
        result
    }

    pub(super) async fn add_at(
        &self,
        remote: &Destination,
        destination: &Address,
        mut account: Option<&mut connect::Reservation<'_>>,
        revisions: RemovalRevisions,
        selection: &Selection,
    ) -> Result<Completed, AddError> {
        let name = remote.name();
        let state = remote.inspect_account(account.as_deref_mut()).await?;
        if let Some(existing) = state.existing {
            if let Some(identity) = &existing.identity {
                let result = self
                    .setup
                    .request_command(Command::SshAlias {
                        identity: identity.clone(),
                        key: existing.key.clone(),
                        destination: destination.as_str().into(),
                        name: name.into(),
                        revisions,
                        by: self.by.clone(),
                    })
                    .await
                    .map_err(|error| error.to_string())?;
                if result.status == 200 {
                    let computer: Computer = serde_json::from_value(result.value)
                        .map_err(|_| "Couldn’t keep the SSH address.")?;
                    let detail = format!("It’s {}, already one of your computers", computer.name);
                    for id in ["files", "engine", "starting", "seeding", "joining"] {
                        self.step(id, StepState::Done, &detail).await?;
                    }
                    return Ok(Completed::Known(computer));
                }
                if result.status != 404 {
                    return Err(result.value["message"]
                        .as_str()
                        .unwrap_or("Couldn’t keep the SSH address.")
                        .into());
                }
            }
            return Err(AddError::occupied(name));
        }
        let copy = if let Some(account) = account.as_deref_mut() {
            let (setup_id, primary) = {
                let view = self.setup.views.borrow();
                (
                    view.setup["setup"].as_str().unwrap_or_default().to_owned(),
                    view.setup["primary"]["key"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            };
            let mut fresh = fresh::Fresh::new(&setup_id, &primary, selection);
            if let Some(before) = &state.fresh {
                if !before.same_scope(&fresh) {
                    return Err("This OS account still has an interrupted add. Finish that attempt or remove the interrupted installation first.".into());
                }
                if before.phase == fresh::Phase::Copying && !before.same_selection(&fresh) {
                    return Err("The interrupted add had a different choice of sign-ins and keys. Resume with that choice or remove the interrupted installation first.".into());
                }
                fresh.phase = before.phase;
            }
            if state.pristine || state.fresh.is_some() {
                let seed = crate::seed::source::capture_ssh(&self.files, selection).await
                    .map_err(|(_, message)| if message == crate::seed::source::MISSING {
                        "Some selected sign-ins or keys are no longer available. Open the checklist again and retry."
                    } else { message })?;
                self.admit().await?;
                self.send(Progress::ChosenCredentials(selection.ids().to_vec()))
                    .await?;
                remote
                    .stage_fresh(account, state.fresh.as_ref(), &fresh)
                    .await?;
                Some((fresh, seed))
            } else {
                None
            }
        } else if !selection.empty() {
            return Err("The release has no engine for this machine.".into());
        } else {
            None
        };
        if name != preferences::truncate(destination.as_str(), 100) {
            self.send(Progress::Name(name.to_owned())).await?;
        }
        self.admit().await?;
        let detail = if state.older_sessions {
            "Older Kuvo Code sessions stay there and aren’t imported."
        } else {
            ""
        };
        self.step("files", StepState::Now, detail).await?;
        remote
            .install(self, account.as_deref_mut(), state.fresh.is_some())
            .await?;
        let mut started = None;
        let enrolled = self
            .finish_enrollment(remote, account.as_deref_mut(), copy, &mut started)
            .await;
        let (computer, identity, invitation) = match enrolled {
            Ok(enrolled) => enrolled,
            Err(mut error) => {
                if !matches!(error.outcome, FailureOutcome::AccountOccupied)
                    && let (Some(fresh), Some(account)) = (started, account)
                {
                    let settled = account.can_cleanup();
                    let rolled = if settled {
                        remote.rollback_seed(account, &fresh).await
                    } else {
                        connect::RolledBack::Unconfirmed
                    };
                    let stopped = self.stop.load(Ordering::Acquire);
                    // The sign-ins it copied stay in that computer's OpenCode where they couldn't be removed.
                    let kept = format!("the sign-ins copied there couldn’t be: they stay in OpenCode on {name}, where you can remove them.");
                    match (stopped, rolled) {
                        (true, connect::RolledBack::Unconfirmed) => {
                            error = AddError {
                                title: Some(format!("{name} is still running Kuvo Code")),
                                message: format!(
                                    "This was stopped after Kuvo Code had started on {name}, and it couldn’t be stopped there again. Kuvo Code may still be running on {name}, with the keys and sign-ins copied there. Add {name} again, then uninstall it from its page."
                                ),
                                outcome: FailureOutcome::RollbackUnconfirmed,
                                again: true,
                            };
                        }
                        (true, connect::RolledBack::SignInsKept) => {
                            error = AddError {
                                title: Some(format!("{name} still has the sign-ins copied there")),
                                message: format!(
                                    "This was stopped after your sign-ins were copied to {name}. Kuvo Code was stopped there again and the keys copied there were deleted, but {kept}"
                                ),
                                outcome: FailureOutcome::RollbackUnconfirmed,
                                again: true,
                            };
                        }
                        (true, connect::RolledBack::Cleared) => {}
                        (false, connect::RolledBack::Cleared) => error.message.push_str(&format!(
                            " Kuvo Code was stopped on {name} again, and the keys and sign-ins copied there were deleted."
                        )),
                        (false, connect::RolledBack::SignInsKept) => error.message.push_str(&format!(
                            " Kuvo Code was stopped on {name} again and the keys copied there were deleted, but {kept}"
                        )),
                        (false, connect::RolledBack::Unconfirmed) if settled => error.message.push_str(&format!(
                            " Kuvo Code may still be running on {name}, with the keys and sign-ins copied there. Add {name} again, then uninstall it from its page."
                        )),
                        (false, connect::RolledBack::Unconfirmed) => {}
                    }
                }
                return Err(error);
            }
        };
        let done = self
            .setup
            .request_command(Command::SshAddress {
                key: computer.key.clone(),
                invite: invitation,
                destination: destination.as_str().into(),
                identity,
                distro: remote.distro(),
                by: self.by.clone(),
            })
            .await
            .map_err(|error| error.to_string())?;
        if done.status != 200 {
            return Err(done.value["message"]
                .as_str()
                .unwrap_or("Couldn’t keep the SSH address.")
                .into());
        }
        // (Its name here has a number where another computer had it already.)
        let name = done.value["name"].as_str().map_or(computer.name, str::to_owned);
        Ok(Completed::New(Computer { key: computer.key, name }))
    }

    pub(super) async fn finish_enrollment(
        &self,
        remote: &Destination,
        mut account: Option<&mut connect::Reservation<'_>>,
        copy: Option<(fresh::Fresh, crate::seed::source::SshSeed)>,
        started: &mut Option<fresh::Fresh>,
    ) -> Result<(Computer, String, String), AddError> {
        let name = remote.name();
        self.admit().await?;
        if let Some((mut fresh, seed)) = copy {
            let account = account
                .as_deref_mut()
                .ok_or("The SSH account is no longer reserved.")?;
            // (Each step after this one the copy there says as it starts it.)
            self.step("engine", StepState::Now, "").await?;
            let previous = fresh.clone();
            fresh.phase = fresh::Phase::Copying;
            remote.stage_fresh(account, Some(&previous), &fresh).await?;
            self.admit().await?;
            *started = Some(fresh.clone());
            let renewing = seed.renewing;
            let copied = remote.copy_seed(self, account, &fresh, seed).await?;
            self.admit().await?;
            self.step("seeding", StepState::Done, &copied.detail(name, renewing))
                .await?;
        } else {
            self.step("engine", StepState::Done, "").await?;
            self.step("starting", StepState::Done, "").await?;
            let detail = if account.is_some() {
                "It keeps its own"
            } else {
                "Nothing to copy."
            };
            self.step("seeding", StepState::Done, detail).await?;
        }
        self.step("joining", StepState::Now, "").await?;
        let invite = self
            .setup
            .request_command(Command::InstallerCode(None, self.by.clone()))
            .await
            .map_err(|error| error.to_string())?;
        let code = invite.value["code"].as_str().ok_or_else(|| {
            invite.value["message"]
                .as_str()
                .unwrap_or("Your main computer could not issue an installer code.")
                .to_owned()
        })?;
        let invitation = crate::installer::Code::read(code)
            .map(|(code, _)| crate::installer::hash(&code.token))
            .ok_or("Your main computer could not issue an installer code.")?;
        self.admit().await?;
        let (computer, identity) = remote.enroll(self, account, name, code).await?;
        Ok((computer, identity, invitation))
    }
}

/// Adding a computer over SSH ended: how, and how long it took and each of its steps took:
/// reaching it (until its files go), installing (until its settings are copied or it joins),
/// and joining.
fn added_computer(
    began: std::time::Instant,
    steps: &[(&'static str, std::time::Instant)],
    failed: Option<&super::AddError>,
) {
    use kuvo_telemetry::{catalog::{Code, ComputerAdded, Outcome}, values::Ms};
    let first = |names: &[&str]| steps.iter().find(|(id, _)| names.contains(id)).map(|(_, at)| *at);
    let span = |from: Option<std::time::Instant>, to: Option<std::time::Instant>| {
        from.zip(to).and_then(|(from, to)| Ms::new(to.saturating_duration_since(from).as_millis() as u64))
    };
    let (files, settled, joining) = (first(&["files"]), first(&["seeding", "joining"]), first(&["joining"]));
    let end = failed.is_none().then(std::time::Instant::now);
    kuvo_telemetry::record(ComputerAdded {
        outcome: Some(if failed.is_none() { Outcome::Succeeded } else { Outcome::Failed }),
        code: failed.map(|error| match error.outcome {
            super::FailureOutcome::AccountOccupied => Code::Conflict,
            super::FailureOutcome::RollbackUnconfirmed | super::FailureOutcome::ReservationCleanup(_) => Code::Unavailable,
            super::FailureOutcome::Operation => Code::Other,
        }),
        total_ms: Ms::new(began.elapsed().as_millis() as u64),
        reach_ms: span(Some(began), files),
        install_ms: span(files, settled),
        join_ms: span(joining, end),
    });
}
