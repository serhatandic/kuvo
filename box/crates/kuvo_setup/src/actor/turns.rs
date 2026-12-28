//! The owner's turns: one request, relay message, file change or deadline at a time, and its restart after a panic.
use super::*;

impl Owner {
    /// A removal approved for this computer prepares its wipe until the resident can stop.
    pub(super) async fn prepare_wipe(&mut self) {
        #[cfg(target_os = "macos")]
        if self.kind == ComputerKind::Mac
            && let Err(error) =
                crate::wipe::prepare_app_wipe(self.files.root(), &mut self.link, self.handle.clone()).await
        {
            crate::uninstall::log_cleanup(&self.files, &error);
            eprintln!("preparing app-owned wipe: {error}");
        }
        if self.kind == ComputerKind::Machine
            && let Err(error) =
                crate::wipe::prepare_headless(self.files.root(), &mut self.link, self.handle.clone()).await
        {
            crate::uninstall::log_cleanup(&self.files, &error);
            eprintln!("preparing wipe: {error}");
        }
    }

    pub(super) fn pending_maintenance(&self) -> bool {
        ["localWipe", "removalSource"]
            .iter()
            .any(|field| self.link.extra.get(*field).is_some_and(|value| !value.is_null()))
            || self.link.extra.contains_key("localUnlink")
            || self.pending_unlinks()
            || self.pending_handover.is_some()
            || self.forwarded_handover.is_some()
            || !self.pending_devices.is_empty()
            || !self.pending_queue_labels.is_empty()
            || !self.pending_stars.is_empty()
            || self.forwarding.has_pending()
    }

    /// Serves requests and keeps the setup current until every handle is gone. A step that
    /// panics leaves what's in memory half changed, so the owner starts again from what it saved.
    pub(super) async fn run(mut self) {
        let mut watching = self.watching();
        self.usage.note_off(&self.link);
        self.stay_connected();
        loop {
            match kuvo_server::supervised::guard("This computer's setup", self.step(&mut watching)).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => {
                    self.handle.restarts.note();
                    if let Err(error) = self.reload().await {
                        eprintln!("This computer's setup couldn't start again: {error}");
                        return;
                    }
                    watching.maintenance = Some(Instant::now());
                }
            }
        }
    }

    /// Starts again from what's saved, as a new start of the box reads it.
    pub(super) async fn reload(&mut self) -> Result<(), Error> {
        let relay = self.link.relay.clone();
        let overlay = if self.kind == ComputerKind::Mac {
            mac_host::read(&self.files, &self.name, relay.clone()).await?
        } else {
            None
        };
        let (mut link, identity) =
            open(self.files.root(), &self.files, &self.name, self.kind, relay, overlay)?;
        for field in ["sharedPending", "sharedInterrupted", "sharedReceipts"] {
            link.extra.shift_remove(field);
        }
        self.subagents_dirty = super::subagents::mirror(&self.files, &link).inspect_err(|error| eprintln!("keeping your subagents: {error}")).is_err();
        self.link = link;
        self.changes.taking = None;
        self.identity = identity;
        self.exports.clear();
        self.inventories.clear();
        self.member_documents.clear();
        if let Some(peers) = self.handle.heard.get() {
            peers.confirm_documents(None);
        }
        self.parts = Parts::default();
        self.manifests.clear();
        self.pending_tips.clear();
        self.pending_handover = None;
        self.unlink_challenge = None;
        self.pending_devices.clear();
        self.pending_queue_labels.clear();
        self.pending_stars.clear();
        self.waiting_edits.clear();
        self.forwarded_handover = None;
        self.next = Some(Instant::now());
        self.wake_edits();
        self.next_stars_offer = Instant::now();
        self.write_card()?;
        self.refresh();
        Ok(())
    }

    pub(super) fn watching(&self) -> Watching {
        let hub = kuvo_os::watch::WatchHub::default();
        let mut files = kuvo_os::watch::FileSet::new(hub.clone());
        files.set_targets(
            [
                "bots/kit.json",
                "box/time-zone.json",
                "wakes/timezone",
                "wakes/zoneinfo",
                "run/launch.env",
                "box/models.json",
            ]
            .map(|name| self.files.path(name))
            .to_vec(),
            vec![(self.files.path("run/owned-data/edit-outbox"), false)],
        );
        let mut lease_files = kuvo_os::watch::FileSet::new(hub);
        let clock_offset = self.lease.test_clock_offset();
        if clock_offset.is_some() {
            lease_files.set_files(vec![self.files.path("run/test-setup-clock.json")]);
        }
        Watching {
            files,
            lease_files,
            clock_offset,
            numbers: kuvo_store::work_queue::numbers(),
            maintenance: Some(Instant::now()),
        }
    }

    /// One turn of the owner: one request, relay message, file change or deadline. False once
    /// every handle is gone.
    pub(super) async fn step(&mut self, watching: &mut Watching) -> bool {
        let Watching {
            files,
            lease_files,
            clock_offset,
            numbers,
            maintenance,
        } = watching;
        // (A code that runs out here, or the time a removed computer has to hear that it's done, is the
        // last reason to stay connected.)
        let stay_ends = [self.code_until(), self.unheard_until()].into_iter().flatten().min().map(|until| {
            Instant::now() + Duration::from_millis(until.saturating_sub(lease::wall()).max(1))
        });
        // (And one it told that it was removed may still answer.)
        self.unlink_answers = self.unlink_answers.filter(|until| *until > Instant::now());
        let until = [self.next, self.next_edits, self.next_reports, *maintenance, stay_ends, self.unlink_answers, self.usage.quiet_until]
            .into_iter()
            .flatten()
            .min();
        let event = self.network.as_mut().map(|relay| &mut relay.events);
        let adding = !self.forwarding.jobs.is_empty();
        tokio::select! {
            () = std::future::ready(()), if self.primary_bot_dirty => self.primary_bot_tick().await,
            command = self.rx.recv() => {
                let Some(request) = command else { return false; };
                self.request(request).await;
            }
            finished = self.forwarding.jobs.join_next(), if adding => {
                if let Some(Ok(finished)) = finished { self.finish_add_request(finished).await; }
            }
            incoming = async { match event { Some(events) => events.recv().await, None => std::future::pending().await } } => match incoming {
                Ok(event) => {
                    if let Err(error) = self.receive(&event).await { eprintln!("setup relay message: {error}"); }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // (That the connection ended may be among those missed.)
                    self.unhear_usage();
                    self.next = Some(Instant::now());
                    self.wake_edits();
                    *maintenance = Some(Instant::now());
                    // (A computer that's to hear it was removed may have come back among those.)
                    self.tell_unlinks_now();
                }
                Err(broadcast::error::RecvError::Closed) => self.network = None,
            },
            _ = files.changed() => {
                // Writing an edit or a receipt also trips this watcher. Don't
                // undo the pause between attempts on the remaining edits.
                self.next_edits.get_or_insert_with(Instant::now);
                self.next_reports = Some(Instant::now());
                self.next_stars_offer = Instant::now();
                *maintenance = Some(Instant::now());
                self.refresh();
            },
            _ = lease_files.changed() => {
                let offset = self.lease.test_clock_offset();
                if offset != *clock_offset {
                    *clock_offset = offset;
                    if self.lease_needed() { self.next = Some(Instant::now()); }
                }
            },
            _ = numbers.changed() => {
                if self.lease_needed() && self.lease.needs_number_reserve(&self.files, &self.link) { self.next = Some(Instant::now()); }
            },
            () = async { match until { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {
                timer_fires::fired(Timer::SetupDeadline);
                if self.next.is_some_and(|at| at <= Instant::now()) {
                    self.next = Some(Instant::now() + Duration::from_secs(2));
                    if let Err(error) = self.tick().await && !matches!(error, Error::Relay(_) | Error::Conflict) { eprintln!("setup heartbeat: {error}"); }
                }
                if self.next_edits.is_some_and(|at| at <= Instant::now()) {
                    self.next_edits = None;
                    if let Err(error) = self.flush_edits().await {
                        eprintln!("setup edit delivery: {error}");
                    }
                }
                if self.next_reports.is_some_and(|at| at <= Instant::now()) {
                    self.next_reports = None;
                    let untold = self.tell_untold().await.unwrap_or_else(|error| {
                        eprintln!("telling the main computer what was removed: {error}");
                        Some(Instant::now() + Duration::from_secs(5))
                    });
                    let changed = self.tell_changed_alone().await.unwrap_or_else(|error| {
                        eprintln!("telling the main computer what was changed here: {error}");
                        Some(Instant::now() + Duration::from_secs(60))
                    });
                    self.next_reports = self.next_reports.into_iter().chain(untold).chain(changed).min();
                }
                if maintenance.is_some_and(|at| at <= Instant::now()) {
                    self.prepare_wipe().await;
                    if self.next_unlink <= Instant::now() { self.tell_unlinks().await; }
                    self.expire_handover().await;
                    self.expire_device_changes();
                    self.expire_model_stars();
                    if let Err(error) = self.offer_model_stars().await && !matches!(error, Error::Fenced | Error::Conflict) { eprintln!("checking existing model stars: {error}"); }
                    self.retry_computer_requests().await;
                    *maintenance = if self.pending_maintenance() { Some(Instant::now() + Duration::from_secs(2)) }
                        else if self.model_stars_pending() { Some(self.next_stars_offer) } else { None };
                }
                self.refresh();
            }
        }
        self.answer_changed().await;
        if self.hear_usage() {
            self.refresh();
        }
        if self.pending_maintenance() && maintenance.is_none() {
            *maintenance = Some(Instant::now() + Duration::from_secs(2));
        }
        if self.lease.removals_done && let Err(error) = self.look_at_removals().await {
            eprintln!("asking what a removed computer said: {error}");
        }
        // (With no lease to keep, `tick` ends its own timer once it has run. Ended here, a look still
        // due would never happen: the first one, when a request comes before it.)
        if self.next.is_none() && self.lease_needed() {
            self.next = Some(Instant::now());
        }
        self.stay_connected();
        true
    }
}

/// What the owner watches between its turns.
pub(super) struct Watching {
    pub(super) files: kuvo_os::watch::FileSet,
    pub(super) lease_files: kuvo_os::watch::FileSet,
    pub(super) clock_offset: Option<i64>,
    pub(super) numbers: tokio::sync::watch::Receiver<u64>,
    pub(super) maintenance: Option<Instant>,
}
