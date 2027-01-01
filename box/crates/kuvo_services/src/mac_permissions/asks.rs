//! mac_ask is posted like a Vault request. One card on this Mac owns each switch.
//! Every conversation gets its own durable answer, even if the Helper or box restarts.
mod book;
mod card;

use super::*;
use book::{Book, Decision, Waiter};
use card::View;
use kuvo_engine::{Engine, ExternalAsk, ExternalAskKind, ExternalDecision, ExternalReply, ExternalWaiting, LateAnswer};
use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
use kuvo_store::now_ms_u64 as now;
use tokio::sync::{Mutex as Gate, Notify, watch};

#[derive(Clone)]
pub struct MacAsks(Arc<Inner>);

struct Inner {
    service: Arc<Service>,
    screen: Arc<dyn Screen>,
    name: Box<dyn Fn() -> String + Send + Sync>,
    // Order the observations themselves, not just their arrival on the cards.
    checking: Gate<()>,
    book: Gate<Book>,
    waiting: watch::Sender<Arc<Vec<ExternalWaiting>>>,
    // A shared switch has one card, but every waiter can take back its own request.
    waiters: watch::Sender<Vec<Waiter>>,
    changed: Notify,
}

impl MacAsks {
    pub(super) fn new(
        service: Arc<Service>,
        screen: Arc<dyn Screen>,
        name: impl Fn() -> String + Send + Sync + 'static,
    ) -> Self {
        let book = Book::read(&service.home);
        let waiting = watch::channel(Arc::new(book.waiting())).0;
        Self(Arc::new(Inner {
            service,
            screen,
            name: Box::new(name),
            checking: Gate::default(),
            waiters: watch::channel(book.waiters()).0,
            book: Gate::new(book),
            waiting,
            changed: Notify::new(),
        }))
    }

    /// Hold the real lock across an agent event in the resident's concurrency test.
    #[cfg(feature = "agent-runtime-fixture")]
    pub async fn hold_book_for_test(&self) -> impl Drop + '_ {
        self.0.book.lock().await
    }

    pub fn waiting(&self) -> watch::Receiver<Arc<Vec<ExternalWaiting>>> {
        self.0.waiting.subscribe()
    }

    fn publish(&self, book: &Book) {
        self.0.waiters.send_replace(book.waiters());
        self.0.waiting.send_replace(Arc::new(book.waiting()));
    }

    pub fn has_open_for(&self, session: &str) -> bool {
        self.0.waiters.borrow().iter().any(|w| w.asked_by(session))
    }

    pub fn open_for(&self, session: &str) -> Vec<(String, String)> {
        self.0.waiters.borrow().iter().filter(|w| w.asked_by(session))
            .map(|w| (w.id.clone(), w.permission.title().to_owned())).collect()
    }

    pub async fn withdraw(&self, session: &str, id: &str) -> std::io::Result<bool> {
        let _order = self.0.checking.lock().await;
        let mut book = self.0.book.lock().await;
        for key in Permission::ALL {
            let switch = book.get(key);
            if switch.decision.is_none() && switch.waiters.iter().any(|w| w.asked_by(session) && w.id == id) {
                book.forget(key, id)?;
                self.publish(&book);
                self.0.changed.notify_one();
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub async fn title(&self, id: &str) -> Option<String> {
        let book = self.0.book.lock().await;
        Permission::ALL
            .into_iter()
            .find(|&key| book.get(key).owner().is_some_and(|w| w.id == id))
            .map(|key| key.question(&(self.0.name)()))
    }

    pub async fn cards(&self, sessions: &[String], viewer: &DispatchRequest) -> Result<Vec<ExternalAsk>, Refusal> {
        let book = self.0.book.lock().await;
        let mut cards = Vec::new();
        for key in Permission::ALL {
            let switch = book.get(key);
            if let Some(owner) = switch.owner().filter(|owner| sessions.contains(&owner.session)) {
                cards.push(
                    switch
                        .view
                        .card(owner, switch.waiters.len(), &(self.0.name)(), viewer)?,
                );
            }
        }
        Ok(cards)
    }

    /// The tool can put up a card. It never asks macOS, opens Settings or answers a card.
    pub async fn request(&self, session: &str, args: &Map<String, Value>) -> Result<String, String> {
        self.request_for(session, None, args).await
    }

    pub async fn request_for(&self, session: &str, child: Option<&str>, args: &Map<String, Value>) -> Result<String, String> {
        let key = match args.get("permission").and_then(Value::as_str) {
            Some("screen") => Permission::ScreenRecording,
            Some("accessibility") => Permission::Accessibility,
            Some("files") => Permission::FullDiskAccess,
            _ => return Err("Name one permission, screen, accessibility or files.".into()),
        };
        let why = args
            .get("why")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if why.trim_matches(['"', '“', '”']).trim().is_empty() || why.chars().count() > 200 {
            return Err("Say what you need to do in up to 200 characters.".into());
        }
        let _order = self.0.checking.lock().await;
        if !self.0.service.kind().permissions().contains(&key) {
            return Ok("This macOS permission doesn’t apply to Kuvo on this computer.".into());
        }
        let facts = self
            .0
            .service
            .clone()
            .read(None)
            .await
            .map_err(|_| "Kuvo couldn’t check this Mac’s permissions.")?;
        let view = View::of(key, &facts, self.0.screen.at_screen(), false);
        let mut book = self.0.book.lock().await;
        let name = key.title();
        let stamp = now();
        let failed = |_| "Kuvo couldn’t save the permission request on this Mac.";
        book.clear_settled(key, view.allowed == Some(true), stamp)
            .map_err(failed)?;
        match view.allowed {
            Some(true) => {
                if book.get(key).owner().is_some() {
                    book.decide(key, true, stamp).map_err(failed)?;
                    self.publish(&book);
                    self.0.changed.notify_one();
                }
                return Ok(format!("{name} is already allowed. Check for another cause."));
            }
            None => {
                return Ok(format!(
                    "Kuvo Helper couldn’t confirm {name}. No request was made. Try checking again later."
                ));
            }
            Some(false) => {}
        }
        let switch = book.get(key);
        if let Some(decision) = switch.decision {
            return Ok(if decision.allowed {
                "Kuvo is delivering the previous answer. Check again in a moment.".into()
            } else {
                format!("The user chose Not Now for {name}. Go on without it and don’t ask again.")
            });
        }
        let first = switch.owner().is_none();
        if !switch.waiters.iter().any(|w| w.session == session) {
            book.add(key, session, child, why, stamp).map_err(failed)?;
            if first {
                book.get_mut(key).view = view;
            }
            self.publish(&book);
            self.0.changed.notify_one();
        }
        let line = if first {
            "Asked the user on a card in this conversation."
        } else {
            "Kuvo is already waiting for this permission on one card."
        };
        Ok(format!(
            "{line} Kuvo will tell you when {name} is allowed or the user chooses Not Now, even after your turn ends. Don’t poll or ask again."
        ))
    }

    /// The app's button is only a request to show the pane. Only a fresh observation
    /// can say Allowed. A stale click cannot answer a new owner's card.
    pub async fn reply(&self, answer: ExternalReply<'_>) -> Result<(), Refusal> {
        let _order = self.0.checking.lock().await;
        if !app(&answer.request.caller) {
            return Err(Refusal::new(StatusCode::FORBIDDEN, "Answer this request in Kuvo."));
        }
        let gone = || Refusal::new(StatusCode::NOT_FOUND, "This permission isn’t waiting any more.");
        let key = {
            let book = self.0.book.lock().await;
            Permission::ALL
                .into_iter()
                .find(|&key| {
                    book.get(key)
                        .owner()
                        .is_some_and(|w| w.id == answer.id && w.session == answer.session)
                })
                .ok_or_else(gone)?
        };
        // Both Helper calls may take a while. A stop or unpairing during either
        // mustn't open a pane on behalf of the conversation that went away.
        let current = async || {
            let book = self.0.book.lock().await;
            app(&answer.request.caller)
                && !answer.cancel.is_cancelled()
                && book.get(key).owner().is_some_and(|w| w.id == answer.id)
        };
        let service = self.0.service.clone();
        let screen = self.0.screen.clone();
        let name = (self.0.name)();
        let mut facts = service.clone().read(None).await?;
        let view = View::of(key, &facts, screen.at_screen(), false);
        let reject = answer.decision == ExternalDecision::Reject;
        if !current().await {
            return Err(gone());
        }
        if answer.decision == ExternalDecision::Always {
            return Err(Refusal::new(StatusCode::BAD_REQUEST, "Only macOS can allow this."));
        }
        let mut opened = false;
        if !reject && view.allowed == Some(false) && view.at == Some(AtScreen::You) {
            if answer.item == Some("finder") {
                let home = service.home.clone();
                return tokio::task::spawn_blocking(move || {
                    if screen.at_screen() != Some(AtScreen::You) {
                        return Err(gone());
                    }
                    screen.reveal(&home.join("bin/Kuvo Helper.app")).map_err(|_| {
                        Refusal::new(
                            StatusCode::BAD_GATEWAY,
                            format!("Finder couldn’t show Kuvo Helper on {name}."),
                        )
                    })
                })
                .await
                .map_err(|_| unkept())?;
            }
            facts = service.ask(key).await?;
            if View::of(key, &facts, screen.at_screen(), false).allowed == Some(false) {
                if !current().await {
                    return Err(gone());
                }
                let permissions = json!(facts);
                let display = screen.clone();
                tokio::task::spawn_blocking(move || {
                    crate::settings::open_on_screen(&*display, &permissions, key.name(), &name, false)
                })
                .await
                .map_err(|_| unkept())??;
                opened = true;
            }
        }
        let mut book = self.0.book.lock().await;
        let switch = book.get_mut(key);
        if switch.owner().is_none_or(|w| w.id != answer.id) {
            return Err(gone());
        }
        if opened {
            switch.opened_at = Some(tokio::time::Instant::now());
        }
        switch.view = View::of(key, &facts, screen.at_screen(), switch.opened_at.is_some());
        let allowed = switch.view.allowed == Some(true);
        if reject || allowed {
            book.decide(key, allowed, now()).map_err(|_| unkept())?;
        }
        self.publish(&book);
        self.0.changed.notify_one();
        Ok(())
    }

    pub async fn forget_session(&self, session: &str) {
        let mut book = self.0.book.lock().await;
        for key in Permission::ALL {
            let Some(id) = book
                .get(key)
                .waiters
                .iter()
                .find(|w| w.session == session)
                .map(|w| w.id.clone())
            else {
                continue;
            };
            if let Err(error) = book.forget(key, &id) {
                eprintln!("Kuvo couldn’t withdraw a Mac permission request: {error}");
                continue;
            }
            self.publish(&book);
            self.0.changed.notify_one();
        }
    }

    /// One local observation covers every pending switch. No timer, Helper or relay
    /// request while idle. The ordinary asks stream filters unchanged cards.
    pub async fn follow(self, engine: Engine) {
        loop {
            let delay = self.round(&engine).await;
            tokio::select! {
                () = self.0.changed.notified() => {},
                () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::EngineAsksFollow, delay.unwrap_or_default()), if delay.is_some() => {},
            }
        }
    }

    async fn round(&self, engine: &Engine) -> Option<Duration> {
        let _order = self.0.checking.lock().await;
        let reading = {
            let book = self.0.book.lock().await;
            if !book.pending() {
                return None;
            }
            book.has_card()
        };
        let facts = if reading {
            self.0.service.clone().read(None).await.ok()
        } else {
            None
        };
        // Delivery can outlast the card while an agent comes back. It doesn't
        // need a Helper observation or a check of who is at the screen.
        let at = if reading { self.0.screen.at_screen() } else { None };
        let mut book = self.0.book.lock().await;
        let mut deliveries = Vec::new();
        let mut changed = false;
        for key in Permission::ALL {
            let switch = book.get_mut(key);
            if switch.owner().is_some() {
                let view = facts
                    .as_ref()
                    .map(|f| View::of(key, f, at, switch.opened_at.is_some()))
                    .unwrap_or_default();
                changed |= view != switch.view;
                switch.view = view;
                if switch.view.allowed == Some(true) {
                    if let Err(error) = book.decide(key, true, now()) {
                        eprintln!("Kuvo couldn’t save a Mac permission answer: {error}");
                    } else {
                        changed = true;
                    }
                }
            }
            let switch = book.get(key);
            if let Some(decision) = switch.decision {
                deliveries.extend(switch.waiters.iter().cloned().map(|who| (who, decision)));
            }
        }
        if changed {
            self.publish(&book);
        }
        drop(book);
        drop(_order);
        for (who, decision) in deliveries {
            if decision.expired(now()) || self.deliver(engine, &who, decision).await {
                let mut book = self.0.book.lock().await;
                if let Err(error) = book
                    .forget(who.permission, &who.id)
                    .and_then(|_| book.clear_settled(who.permission, false, now()))
                {
                    eprintln!("Kuvo couldn’t retire a Mac permission answer: {error}");
                }
            }
        }
        let book = self.0.book.lock().await;
        if !book.pending() {
            return None;
        }
        let watching = at == Some(AtScreen::You) && book.recently_opened();
        Some(Duration::from_secs(if watching { 1 } else { 15 }))
    }

    async fn deliver(&self, engine: &Engine, who: &Waiter, decision: Decision) -> bool {
        let Some(wake) = engine.agents_wake_engine() else {
            return false;
        };
        if !self
            .0
            .book
            .lock()
            .await
            .get(who.permission)
            .waiters
            .iter()
            .any(|w| w.id == who.id)
        {
            return true;
        }
        let name = who.permission.title();
        let title = format!("{name} on {}", (self.0.name)());
        let (words, told) = if decision.allowed {
            (
                "Allowed",
                format!("{name} is allowed on this Mac. Retry the blocked step and continue."),
            )
        } else {
            (
                "Not Now. The agent goes on without it.",
                format!("The user chose Not Now for {name}. Go on without it and don’t ask again."),
            )
        };
        let card = json!({
            "id":who.id, "kind":if decision.allowed { "macPermission" } else { "macPermissionLater" }, "title":title, "line":format!("“{}”", who.why),
            "words":words
        });
        let line = format!("{title}. {words}");
        wake.tell_answer(LateAnswer {
            session: &who.session,
            ask: &who.id,
            again: "",
            asked: json!(who.at),
            told: &told,
            line: &line,
            card: Some(&card),
        })
        .await
        .is_ok()
    }
}

fn local(caller: &Caller) -> bool {
    matches!(
        caller,
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            ..
        })
    )
}

fn app(caller: &Caller) -> bool {
    local(caller) || caller.pairing().is_some_and(|pair| pair.is_current())
}

#[cfg(test)]
mod tests;
