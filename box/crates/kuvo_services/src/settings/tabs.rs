//! The box owns an ordered tab. A slow read keeps its place and completes into
//! the same snapshot for subscribers and for the next non-streaming request.
use super::*;
use std::{
    collections::HashMap,
    sync::{Mutex as Lock, Weak},
};
use tokio::sync::OnceCell;

#[derive(PartialEq, Eq)]
struct Owner {
    tab: &'static str,
    transport: kuvo_server::Transport,
    pairing: Option<([u8; 32], String, bool)>,
    setup: Option<(String, u64)>,
    confirms: bool,
    verified: Option<crate::vault::VerifiedVaultClient>,
}

#[derive(Default)]
pub(super) struct Reads(Lock<Vec<(Owner, Arc<Parts>)>>);

type Answer = Result<Value, String>;

#[derive(Default)]
struct Slot {
    value: Option<Answer>,
    job: Option<tokio::task::AbortHandle>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.abort();
        }
    }
}

#[derive(Default)]
pub(super) struct Parts {
    slots: Lock<HashMap<String, Slot>>,
    changed: watch::Sender<()>,
    // Metadata only. A detail finishing should never put the stream back
    // behind another Vault read on the resident's serialized worker.
    primary: Lock<Option<Value>>,
    current: Lock<Weak<OnceCell<Value>>>,
}

impl Parts {
    pub(super) fn primary_matches(&self, test: impl FnOnce(&Value) -> bool) -> bool {
        self.primary.lock().unwrap().as_ref().is_some_and(test)
    }

    /// Only one worker owns a slot. A follow event triggered by its completion
    /// projects the results already there, without starting another cycle.
    pub(super) fn part(
        self: &Arc<Self>,
        id: &str,
        refresh: bool,
        read: impl Future<Output = Answer> + Send + 'static,
    ) -> Option<Answer> {
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.entry(id.to_owned()).or_default();
        if slot.job.is_none() && (refresh || slot.value.is_none()) {
            let weak = Arc::downgrade(self);
            let key = id.to_owned();
            slot.job = Some(
                tokio::spawn(async move {
                    let result = read.await;
                    let Some(parts) = weak.upgrade() else { return };
                    let mut slots = parts.slots.lock().unwrap();
                    let Some(slot) = slots.get_mut(&key) else {
                        return;
                    };
                    slot.job = None;
                    if slot.value.as_ref() != Some(&result) {
                        slot.value = Some(result);
                        parts.changed.send_replace(());
                    }
                })
                .abort_handle(),
            );
        }
        slot.value.clone()
    }

    pub(super) fn pending(&self) -> bool {
        self.slots
            .lock()
            .unwrap()
            .values()
            .any(|s| s.job.is_some() && s.value.is_none())
    }

    fn current(&self) -> Arc<OnceCell<Value>> {
        let mut current = self.current.lock().unwrap();
        if let Some(read) = current.upgrade() {
            return read;
        }
        let read = Arc::new(OnceCell::new());
        *current = Arc::downgrade(&read);
        read
    }
}

impl Context {
    async fn for_tab(mut self, tab: &'static str) -> Self {
        self.whole_tab = true;
        self.parts = None;
        self.vault_client = Default::default();
        let caller = &self.request.caller;
        let verified = if tab == "vault" {
            let proved = self
                .settings
                .vault
                .settings_client(&self.request)
                .await
                .ok();
            let _ = self.vault_client.set(proved.clone());
            if proved.is_none() {
                return self;
            }
            proved
        } else {
            None
        };
        let owner = Owner {
            tab,
            transport: caller.transport(),
            pairing: caller.pairing().map(|p| (p.key, p.id.clone(), p.desktop)),
            setup: self.settings.setup.vault_setup().map(|s| (s.id, s.epoch)),
            confirms: self
                .request
                .headers
                .get("x-kuvo-confirms-you")
                .is_some_and(|v| v == "1"),
            verified,
        };
        {
            let mut reads = self.settings.tabs.0.lock().unwrap();
            let parts = reads
                .iter()
                .position(|(key, _)| *key == owner)
                .map(|i| reads.remove(i).1)
                .unwrap_or_default();
            // Keep idle GET readers bounded. Active streams retain their own handle.
            if reads.len() >= 32 {
                reads.remove(0);
            }
            self.parts = Some(parts.clone());
            reads.push((owner, parts));
        }
        self
    }

    pub(super) async fn primary(&self, path: &'static str) -> Result<Value, Refusal> {
        if !self.refresh
            && let Some(parts) = &self.parts
            && let Some(known) = parts.primary.lock().unwrap().clone()
        {
            return Ok(known);
        }
        let answer = self.ask(Method::GET, path, None).await;
        if let Some(parts) = &self.parts {
            *parts.primary.lock().unwrap() = answer.as_ref().ok().cloned();
        }
        answer
    }

    pub(super) async fn detail(&self, path: &'static str) -> Option<Answer> {
        self.deferred(path, move |ctx| async move {
            ctx.ask(Method::GET, path, None).await
        })
        .await
    }

    pub(super) async fn deferred<F>(
        &self,
        path: &'static str,
        job: impl FnOnce(Context) -> F + Send + 'static,
    ) -> Option<Answer>
    where
        F: Future<Output = Result<Value, Refusal>> + Send + 'static,
    {
        let mut ctx = self.clone();
        ctx.parts = None;
        ctx.cancel = if self.parts.is_some() {
            CancellationToken::new()
        } else {
            self.cancel.child_token()
        };
        let read = async move {
            let _cancel = ctx.cancel.clone().drop_guard();
            match job(ctx).await {
                Ok(value) => Ok(value),
                Err(error) => Err(pages::said(error, "This computer couldn’t read it.").await),
            }
        };
        match &self.parts {
            Some(parts) => parts.part(path, self.refresh, read),
            None => Some(read.await),
        }
    }
}

const TABS: &[(&str, &[Section])] = &[
    ("overview", &[Section::Computer]),
    // COMPAT(2027-06-23): apps and boxes from before Accounts was one page for all computers read
    // each computer's own; the page itself is made from it too.
    ("accounts", &[Section::Accounts, Section::Usage]),
    ("agents", &[Section::Conversations]),
    ("projects", &[Section::Worktrees]),
    ("vault", &[Section::Vault]),
    ("storage", &[Section::Storage]),
    ("advanced", &[Section::Advanced]),
];

fn tab(id: &str) -> Result<&'static (&'static str, &'static [Section]), Refusal> {
    TABS.iter()
        .find(|(name, _)| *name == id)
        .ok_or_else(|| missing("This computer has no settings tab by that name."))
}

async fn read(ctx: &Context, (id, sections): &(&str, &[Section])) -> Value {
    let current = ctx.parts.as_ref().map(|parts| parts.current()).unwrap_or_default();
    current
        .get_or_init(|| async {
            // Start independent details before reading the primary section. Reuse
            // completions that landed while the primary facts were being read.
            let mut details = ctx.clone();
            let mut secondary = Vec::new();
            for &section in &sections[1..] {
                secondary.push(details.read(section).await);
            }
            let mut pages = vec![ctx.read(sections[0]).await];
            details.refresh = false;
            for (&section, first) in sections[1..].iter().zip(secondary) {
                let ready = if ctx.parts.is_some() { details.read(section).await } else { first };
                pages.push(ready);
            }
            for answer in &mut pages {
                action_revisions(answer);
            }
            let pending = ctx.parts.as_ref().is_some_and(|p| p.pending());
            json!({"id":id,"sections":pages,"retryAfter":if *id == "accounts" {2000} else if pending {1000} else {10000}})
        })
        .await
        .clone()
}

/// The overview can change just its introductory line. Compare the rest, including
/// pending reads, before omitting it. The caller replaces the previous value either way.
fn line_update(previous: &mut Value, next: &Value) -> Option<Value> {
    let section = previous.get_mut("sections")?.get_mut(0)?.as_object_mut()?;
    let line = next.get("sections")?.get(0)?.get("line");
    match line {
        Some(line) => section.insert("line".into(), line.clone()),
        None => section.remove("line"),
    };
    (previous == next).then(|| json!({"id":next["id"],"sections":[], "retryAfter":next["retryAfter"],
        "firstLine":line.and_then(Value::as_str).unwrap_or_default()}))
}

pub(super) fn status(id: &str, title: &str, problem: Option<&str>) -> Value {
    match problem {
        Some(why) => json!({"id":id,"title":title,"kind":"status","tone":"warning","line":why}),
        None => json!({"id":id,"title":title,"kind":"status","busy":"Reading…"}),
    }
}

pub(super) fn waiting(section: Section) -> Value {
    let title = kuvo_protocol::settings_pages::sections::described(section.id())
        .map_or(section.id(), |d| d.title);
    page(
        section.id(),
        title,
        vec![group(
            "reading",
            vec![
                json!({"id":format!("reading-{}",section.id()),"title":title,"kind":"status","busy":"Reading…"}),
            ],
        )],
    )
}

pub(super) fn register(routes: &mut Registry, settings: Arc<Settings>) {
    let state = settings.clone();
    routes.register::<get_kuvo_settings_tabs_tab::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(state.clone(), &call);
        async move {
            let tab = tab(&decoded(call.param("tab")))?;
            let _read = kuvo_os::rental::enter_quiet().map_err(kuvo_server::rental_refusal)?;
            let ctx = ctx.for_tab(tab.0).await;
            let setup = ctx.settings.setup.vault_setup().map(|s| (s.id, s.epoch));
            let answer = read(&ctx, tab).await;
            if ctx
                .request
                .caller
                .pairing()
                .is_some_and(|pair| !pair.is_current())
                || setup != ctx.settings.setup.vault_setup().map(|s| (s.id, s.epoch))
            {
                return Err(refused(
                    StatusCode::CONFLICT,
                    "Your setup changed. Open Settings again.",
                ));
            }
            Ok(typed(answer))
        }
    });
    routes.register::<get_kuvo_settings_tabs_tab_events::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(settings.clone(), &call);
        async move {
            let tab = tab(&decoded(call.param("tab")))?;
            let lines = tab.0 == "overview" && call.request.path.ends_with("?lines=1");
            let mut ctx = ctx.for_tab(tab.0).await;
            let mut completed = ctx.parts.as_ref().map(|p| p.changed.subscribe());
            let mut changed = ctx.settings.changed.subscribe();
            use kuvo_store::settings_store::{APPROVAL, SETTINGS, WORK};
            let mut chosen = kuvo_store::settings_store::changes(&ctx.settings.home, &[SETTINGS, WORK, APPROVAL]);
            let mut agent = matches!(tab.0, "accounts" | "agents").then(|| ctx.settings.agent_feed.as_ref().map(|feed| feed.subscribe())).flatten();
            let mut browser = (tab.0 == "overview").then(|| ctx.settings.browser.clone());
            let mut merges = matches!(tab.0, "storage" | "overview").then(|| ctx.settings.worktrees.merges.changed.subscribe());
            let mut old = (tab.0 == "storage").then(|| ctx.settings.old_sessions.changed.subscribe());
            let mut room = (tab.0 == "storage").then(|| ctx.settings.worktrees.job_changes());
            let mut sizes = (tab.0 == "storage").then(|| ctx.settings.measurement.changes());
            let mut trees = (tab.0 == "storage").then(|| kuvo_store::work::WORKTREES.changes(&ctx.settings.home.join("run")));
            let mut setup = matches!(tab.0, "accounts" | "overview" | "vault").then(|| ctx.settings.setup.clone());
            let mut peer = matches!(tab.0, "overview" | "vault").then(|| ctx.settings.peers.clone());
            let mut sessions = (tab.0 == "storage").then(|| ctx.settings.sessions.clone());
            let mut engine = matches!(tab.0, "overview" | "agents").then(|| ctx.settings.engine.states());
            let mut vault = (tab.0 == "vault").then(|| ctx.settings.vault.changes());
            let mut asks = (tab.0 == "vault").then(|| ctx.settings.vault.session_waiting());
            let mut files: Vec<_> = tab.1.iter().map(|section| {
                let mut files = FileSet::new(ctx.settings.watches.clone());
                ctx.settings.watch_files(*section, &mut files);
                files
            }).collect();
            Ok(RouteReply::ndjson::<200>(async_stream::stream! {
                let mut previous = None;
                loop {
                    let Ok(reading) = kuvo_os::rental::enter_quiet() else { break };
                    for (files, section) in files.iter_mut().zip(tab.1) {
                        ctx.settings.watch_files(*section, files);
                    }
                    if ctx.request.caller.pairing().is_some_and(|pair| !pair.is_current()) { break; }
                    let setup_before = ctx.settings.setup.vault_setup().map(|s| (s.id,s.epoch));
                    let answer = read(&ctx, tab).await;
                    drop(reading);
                    if setup_before != ctx.settings.setup.vault_setup().map(|s| (s.id,s.epoch)) {
                        ctx = ctx.for_tab(tab.0).await;
                        completed = ctx.parts.as_ref().map(|p| p.changed.subscribe());
                        continue;
                    }
                    if ctx.request.caller.pairing().is_some_and(|pair| !pair.is_current()) { break; }
                    let words = words_change_in(&answer, kuvo_store::now_ms());
                    if previous.as_ref() != Some(&answer) {
                        let update = previous.as_mut().filter(|_| lines).and_then(|before| line_update(before, &answer));
                        let line = serde_json::from_value(update.unwrap_or_else(|| answer.clone())).map_err(io::Error::other).and_then(JsonLine::new);
                        previous = Some(answer);
                        yield line;
                    }
                    // Recover missed external events only while followed.
                    let interval = Duration::from_secs(if tab.0 == "accounts" { 2 } else { 10 });
                    let interval = words.map_or(interval, |words| interval.min(words));
                    ctx.refresh = true;
                    tokio::select! {
                        _ = watched(&mut completed) => ctx.refresh = false,
                        _ = ctx.cancel.cancelled() => break,
                        result = changed.changed() => if result.is_err() { break; },
                        _ = chosen.changed() => {},
                        _ = agent_events(&mut agent) => {},
                        _ = watched(&mut merges) => {},
                        _ = watched(&mut browser) => ctx.refresh = false,
                        _ = watched(&mut old) => {},
                        _ = watched(&mut room) => {},
                        _ = watched(&mut sizes) => {},
                        _ = watched(&mut trees) => {},
                        result = async { match &mut setup { Some(s) => s.changed().await, None => std::future::pending().await } } => {
                            if !result { setup = None; }
                            ctx = ctx.for_tab(tab.0).await;
                            completed = ctx.parts.as_ref().map(|p| p.changed.subscribe());
                        },
                        result = async { match &mut peer { Some(p) => p.changed().await.is_ok(), None => std::future::pending().await } } => if !result { peer = None; },
                        _ = watched(&mut engine) => {},
                        _ = watched(&mut vault) => {},
                        _ = watched(&mut asks) => {},
                        result = async { match &mut sessions { Some(s) => s.changed_beyond_moments().await, None => std::future::pending().await } } => if !result { sessions = None; },
                        _ = async {
                            let mut watchers = futures_util::stream::FuturesUnordered::new();
                            for files in &mut files { watchers.push(files.changed()); }
                            use futures_util::StreamExt;
                            watchers.next().await;
                        } => {},
                        _ = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::SettingsFollow, interval) => {},
                    }
                }
            }))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_sends_only_the_changed_line_even_with_thousands_of_rows() {
        let rows = (0..5000).map(|i| json!({"id":format!("row-{i}"),"title":"a long history ".repeat(25)})).collect::<Vec<_>>();
        let mut tab = json!({"id":"overview","sections":[{"id":"computer","groups":[{"id":"computer","rows":rows}]}],"retryAfter":10000});
        let mut shown = tab.clone();
        let message = "The browser here runs without Chrome's own protection. Run Kuvo outside the container as a regular user.";
        shown["sections"][0]["line"] = json!(message);
        let update = line_update(&mut tab.clone(), &shown).unwrap();
        assert_eq!(update["firstLine"], message);
        assert_eq!(serde_json::to_vec(&update).unwrap().len(), 65 + message.len());
        let clear = line_update(&mut shown.clone(), &tab).unwrap();
        assert_eq!(clear["firstLine"], "");
        assert_eq!(serde_json::to_vec(&clear).unwrap().len(), 65);
        tab["sections"][0]["groups"][0]["rows"][0]["title"] = json!("changed");
        assert!(line_update(&mut shown, &tab).is_none());
    }

    #[tokio::test]
    async fn concurrent_requests_share_the_snapshot_only_until_it_finishes() {
        let parts = Arc::new(Parts::default());
        let first = parts.current();
        let joined = parts.current();
        let one = first.get_or_init(|| async { json!(1) }).await;
        let two = joined.get_or_init(|| async { panic!("second page read") }).await;
        assert_eq!(one, two);
        drop((first, joined));
        let fresh = parts.current();
        assert_eq!(fresh.get_or_init(|| async { json!(2) }).await, &json!(2));
    }

    #[tokio::test(start_paused = true)]
    async fn ordered_parts_outlive_slow_reads_on_every_settings_tab() {
        for &(tab, sections) in TABS {
            let parts = Arc::new(Parts::default());
            let mut changes = parts.changed.subscribe();
            let (send, receive) = tokio::sync::oneshot::channel();
            let slow = sections[0].id();
            assert!(
                parts
                    .part(slow, true, async move { receive.await.unwrap() })
                    .is_none()
            );
            assert!(parts.part("ready", true, async { Ok(json!(42)) }).is_none());
            changes.changed().await.unwrap();
            for _ in 0..3 {
                tokio::time::advance(Duration::from_secs(30)).await;
                assert_eq!(
                    parts.part("ready", false, std::future::pending()),
                    Some(Ok(json!(42))),
                    "{tab}"
                );
                assert!(
                    parts
                        .part(slow, true, async { panic!("duplicate read") })
                        .is_none(),
                    "{tab}"
                );
                assert!(parts.pending());
            }
            send.send(Ok(json!(7))).unwrap();
            changes.changed().await.unwrap();
            assert_eq!(
                parts.part(slow, false, std::future::pending()),
                Some(Ok(json!(7))),
                "{tab}"
            );
            assert!(!parts.pending());
        }
    }

    #[tokio::test]
    async fn failure_and_retry_are_local_to_one_part() {
        let parts = Arc::new(Parts::default());
        let mut changes = parts.changed.subscribe();
        parts.part("items", true, async { Ok(json!(1)) });
        changes.changed().await.unwrap();
        parts.part("activity", true, async {
            Err("Unreadable file".to_owned())
        });
        changes.changed().await.unwrap();
        assert_eq!(
            parts.part("activity", true, async { Ok(json!(2)) }),
            Some(Err("Unreadable file".to_owned()))
        );
        changes.changed().await.unwrap();
        assert_eq!(
            parts.part("items", false, std::future::pending()),
            Some(Ok(json!(1)))
        );
        assert_eq!(
            parts.part("activity", false, std::future::pending()),
            Some(Ok(json!(2)))
        );
    }
}
