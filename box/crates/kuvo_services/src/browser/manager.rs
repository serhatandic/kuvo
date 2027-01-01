//! Chrome's lifetime belongs to the resident. One launch, shared by viewers
//! and tools, and one deadline when the last browser use has finished.
mod access;
mod asks;
mod page;
mod passkeys;
mod pipe;
mod prompts;
mod sites;
mod tabs;
mod trial_profile;
mod view;
pub(crate) use page::lists_page;
pub(crate) use prompts::client as is_manual_view_client;
pub use sites::Sites;

use super::locale::PageLocale;
use super::{downloads, install::Installer};
use access::Access;
pub use asks::BrowserAsks;
use kuvo_engine::Engine;
use kuvo_protocol::settings_pages::computer::UnprotectedBrowser;
use kuvo_store::files;
use pipe::Pipe;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, Semaphore, broadcast, mpsc, oneshot},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    scripts: HashMap<String, String>,
    search_engines: Vec<SearchEngine>,
}
#[derive(Deserialize)]
struct SearchEngine {
    id: String,
    url: String,
}
impl Config {
    fn script(&self, name: &str) -> &str {
        self.scripts
            .get(name)
            .map(String::as_str)
            .unwrap_or_default()
    }
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    target_id: String,
    title: String,
    url: String,
    #[serde(rename = "type")]
    kind: String,
    opener_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    browser_context_id: Option<String>,
}
#[derive(Clone)]
struct Page {
    target: String,
    session: String,
}
#[derive(Clone)]
struct Claim {
    session: String,
    used: Instant,
    inherited: bool,
}
impl Claim {
    // A popup gets its opener's owner and clock, but isn't the selected
    // page until the conversation actually uses it.
    fn recency(&self) -> (Instant, bool) {
        (self.used, !self.inherited)
    }
}
#[derive(Clone)]
struct PanelTab {
    group: String,
    id: String,
}
#[derive(Clone)]
struct PreviewTarget {
    context: String,
    folder: PathBuf,
}
// The browser can intercept files while a page is still paused. Renderer
// setup, on the other hand, can wait for the first navigation to proceed.
#[derive(Default)]
struct PageSetup {
    protected: tokio::sync::OnceCell<String>,
    renderer: AsyncMutex<()>,
}
#[derive(Default)]
struct Tabs {
    targets: Vec<Target>,
    closing: HashSet<String>,
    pinned: HashSet<String>,
    // Chrome can create a form result without an opener or a form event.
    // Only an address we opened or a link we saw followed can be restored.
    restore_urls: HashMap<String, String>,
    ready: bool,
    active: Option<String>,
    attached: HashMap<String, String>,
    attaching: HashMap<String, Arc<PageSetup>>,
    frame_sessions: HashMap<String, String>,
    passkeys: HashMap<String, String>,
    claims: HashMap<String, Claim>,
    // Using a personal page never transfers its ownership to the task.
    borrowed: HashMap<String, String>,
    // Viewer connection -> (conversation shown alongside the tab, target).
    sharing: HashMap<String, (String, String)>,
    tasks: HashMap<String, tabs::Task>,
    // Personal panel pages, by target and conversation (empty for the landing panel).
    panel_tabs: HashMap<String, PanelTab>,
    closed_panel_tabs: HashSet<String>,
    // Local HTML previews: each target, its isolated Chrome browser context, and the folder it
    // may read files from.
    preview_targets: HashMap<String, PreviewTarget>,
    preview_contexts: HashMap<String, PathBuf>,
    /// Each preview context's own preview page target.
    preview_roots: HashMap<String, String>,
    /// Preview contexts whose own page target hasn't been seen yet (created, not returned).
    preview_awaiting: HashSet<String>,
    snapshots: HashMap<String, String>,
    held: HashMap<String, String>,
    seen: HashSet<String>,
    viewers: usize,
    hold_macs: HashMap<String, String>,
    // The frames loading in each page: a page loads until its last one stops.
    loading: HashMap<String, HashSet<String>>,
    history: HashMap<String, (bool, bool)>,
    dialogs: HashMap<String, Value>,
    choosers: HashMap<String, u64>,
    working: HashMap<String, bool>,
    sizes: HashMap<String, view::Viewport>,
    zooms: HashMap<String, view::PageZoom>,
    /// How wide pages opened lately need to be, by their address (fit.rs).
    widths: HashMap<String, u32>,
    viewer_sizes: HashMap<String, view::ViewerSize>,
    uploads: HashMap<String, Vec<tempfile::TempDir>>,
    frames: HashMap<String, String>,
    notes: HashMap<String, Vec<String>>,
    downloads: HashMap<String, Download>,
    download_notes: HashMap<String, Vec<String>>,
}
impl Tabs {
    fn open(&self, id: &str) -> bool {
        !self.closing.contains(id) && self.targets.iter().any(|t| t.target_id == id)
    }
    fn preview_folder_for(&self, target: &str) -> Option<PathBuf> {
        self.preview_targets.get(target).map(|preview| preview.folder.clone()).or_else(|| {
            self.targets
                .iter()
                .find(|t| t.target_id == target)
                .and_then(|t| t.browser_context_id.as_ref())
                .and_then(|context| self.preview_contexts.get(context))
                .cloned()
        })
    }
    /// Takes a closed tab out, and settles which page is in use without it.
    fn forget(&mut self, id: &str) {
        let closed = self
            .targets
            .iter()
            .position(|t| t.target_id == id)
            .map(|at| self.targets.remove(at));
        self.attached.remove(id);
        self.attaching.remove(id);
        self.pinned.remove(id);
        self.restore_urls.remove(id);
        self.claims.remove(id);
        self.borrowed.retain(|_, page| page != id);
        self.sharing.retain(|_, (_, page)| page != id);
        let panel = self.panel_tabs.remove(id).map(|tab| {
            self.closed_panel_tabs.insert(tab.id);
            tab.group
        });
        self.preview_targets.remove(id);
        if self.active.as_deref() == Some(id) {
            self.active = self.after(closed.and_then(|t| t.opener_id), panel.as_deref());
        }
    }
    /// The page in use after one closed: the page that opened it, else the newest of its own kind
    /// (its panel's, or the agents'), else any.
    fn after(&self, opener: Option<String>, panel: Option<&str>) -> Option<String> {
        let group = |t: &Target| self.panel_tabs.get(&t.target_id).map(|tab| tab.group.as_str());
        let newest = |fits: &dyn Fn(&Target) -> bool| {
            self.targets
                .iter()
                .rev()
                .find(|t| fits(t) && self.open(&t.target_id))
                .map(|t| t.target_id.clone())
        };
        opener
            .filter(|id| self.open(id))
            .or_else(|| newest(&|t| group(t) == panel))
            .or_else(|| newest(&|t| group(t).is_none()))
            .or_else(|| newest(&|_| true))
    }
}
struct Download {
    name: String,
    session: Option<String>,
}

struct Living {
    pipe: Pipe,
    passkey_event: String,
    home: PathBuf,
    config: Arc<Config>,
    engine: Engine,
    asks: BrowserAsks,
    tabs: AsyncMutex<Tabs>,
    last_pages: AsyncMutex<Option<Value>>,
    saved_pages: AsyncMutex<Option<Vec<Value>>>,
    checkpoint: Arc<Notify>,
    turn: Arc<Semaphore>,
    panel_gate: AsyncMutex<()>,
    // A document arriving during a zoom must read the person's new choice for its site.
    zoom_gate: AsyncMutex<()>,
    resize_gate: AsyncMutex<()>,
    changed: Notify,
    events: broadcast::Sender<Value>,
    file_rules: Mutex<HashMap<String, (String, Access)>>,
    /// Isolated preview sessions, by CDP session: the only folder each may read files from.
    preview_rules: Mutex<HashMap<String, PathBuf>>,
    /// Kuvo's own secret places, which this browser never opens (#5588).
    secret_places: kuvo_store::secret_places::SecretPlaces,
    download_staging: PathBuf,
    captures: Mutex<HashMap<view::ViewKey, std::sync::Weak<view::Capture>>>,
    _profile_lock: Arc<kuvo_store::locks::OwnedLock>,
    icons: Mutex<HashSet<String>>,
    codes: page::Codes,
}
impl Living {
    async fn launch(
        home: PathBuf,
        config: Arc<Config>,
        engine: Engine,
        installer: &Installer,
        asks: BrowserAsks,
        events: broadcast::Sender<Value>,
    ) -> io::Result<Arc<Self>> {
        let (build, starting) = installer.starting().await?;
        let starting = Arc::new(starting);
        let folder = home.join("browser");
        let profile_lock_path = folder.join(".profile-editing");
        let profile_lock = Arc::new(
            tokio::task::spawn_blocking(move || {
                kuvo_store::locks::OwnedLock::acquire(&profile_lock_path, Duration::from_secs(10))
            })
            .await
            .map_err(io::Error::other)??,
        );
        trial_profile::recover(&folder, &build)?;
        if let Some((candidate, version)) = installer.trial(&build) {
            // Start with an exact copy of the prior profile kept aside; a newer
            // Chrome can change the on-disk profile before answering DevTools.
            let prepare_folder = folder.clone();
            let prepare_candidate = candidate.clone();
            let prepare_lock = profile_lock.clone();
            let build_lock = starting.clone();
            let preparation = tokio::task::spawn_blocking(move || {
                let (_profile, _build) = (prepare_lock, build_lock);
                trial_profile::prepare(&prepare_folder, &prepare_candidate)
            })
            .await
            .map_err(io::Error::other)?;
            if let Err(error) = preparation {
                eprintln!("Chrome Stable trial deferred: {error}");
                trial_profile::recover(&folder, &build)?;
                installer.reject_trial(&candidate);
            } else {
                match Self::launch_build(
                    home.clone(),
                    config.clone(),
                    engine.clone(),
                    &candidate,
                    Some(&version),
                    asks.clone(),
                    events.clone(),
                    profile_lock.clone(),
                )
                .await
                {
                    Ok(live) => match installer.accept_trial(&candidate, &build) {
                        Ok(()) => {
                            if let Err(error) = trial_profile::recover(&folder, &candidate) {
                                eprintln!("Couldn't remove old Chrome profile backup: {error}");
                            }
                            return Ok(live);
                        }
                        Err(error) => {
                            eprintln!("Couldn't select Chrome Stable {version}: {error}");
                            live.stop().await;
                            trial_profile::recover(&folder, &build)?;
                            installer.reject_trial(&candidate);
                        }
                    },
                    Err(error) => {
                        eprintln!("Chrome Stable {version} failed to start: {error}");
                        trial_profile::recover(&folder, &build)?;
                        installer.reject_trial(&candidate);
                    }
                }
            }
        }
        Self::launch_build(
            home,
            config,
            engine,
            &build,
            None,
            asks,
            events,
            profile_lock,
        )
        .await
    }
    async fn launch_build(
        home: PathBuf,
        config: Arc<Config>,
        engine: Engine,
        build: &Path,
        version: Option<&str>,
        asks: BrowserAsks,
        events: broadcast::Sender<Value>,
        profile_lock: Arc<kuvo_store::locks::OwnedLock>,
    ) -> io::Result<Arc<Self>> {
        // Resolve fallible local setup before launching the browser.
        let download_staging = downloads::prepare(&home)?;
        let pending = downloads::pending(&download_staging)?;
        let passkey_event = passkeys::event_name()?;
        let locale = PageLocale::current();
        let pipe = Pipe::launch(&home, build, &locale).await?;
        if let Some(version) = version {
            let actual = pipe.call("Browser.getVersion", json!({}), None).await;
            if !actual.as_ref().is_ok_and(|actual| {
                actual["product"].as_str().is_some_and(|product| {
                    product.strip_prefix("Chrome/") == Some(version)
                        || product.strip_prefix("HeadlessChrome/") == Some(version)
                })
            }) {
                pipe.stop_and_wait().await;
                return Err(io::Error::other(
                    "Chrome did not report the expected version.",
                ));
            }
        }
        // Set permissions before restoring pages. Notifications stay at Chrome's
        // default (ask), without granting any site access.
        for (name, setting) in [
            ("camera", "denied"),
            ("microphone", "denied"),
            ("geolocation", "denied"),
            ("notifications", "prompt"),
        ] {
            if let Err(error) = pipe
                .call(
                    "Browser.setPermission",
                    json!({"permission":{"name":name},"setting":setting}),
                    None,
                )
                .await
            {
                pipe.stop_and_wait().await;
                return Err(error);
            }
        }
        // A machine browser has no previous Mac panel to take in.
        let taken = home.join("browser/app-data-read");
        if !taken.exists() {
            let _ = files::write_secret(
                &taken,
                json!({"at":kuvo_store::now_ms(),"from":null})
                    .to_string()
                    .as_bytes(),
            );
        }
        let secret_places = kuvo_store::secret_places::SecretPlaces::of(&home);
        let live = Arc::new(Self {
            pipe,
            passkey_event,
            secret_places,
            home,
            config,
            engine,
            asks,
            tabs: AsyncMutex::default(),
            last_pages: AsyncMutex::default(),
            saved_pages: AsyncMutex::default(),
            checkpoint: Arc::default(),
            turn: Arc::new(Semaphore::new(1)),
            panel_gate: AsyncMutex::new(()),
            zoom_gate: AsyncMutex::new(()),
            resize_gate: AsyncMutex::new(()),
            changed: Notify::new(),
            events,
            file_rules: Mutex::default(),
            preview_rules: Mutex::default(),
            download_staging,
            captures: Mutex::default(),
            _profile_lock: profile_lock,
            icons: Mutex::default(),
            codes: page::Codes::default(),
        });
        let mut events = live.pipe.events();
        for guid in pending {
            if let Ok(Some((session, name))) = downloads::owner(&live.download_staging, &guid) {
                let live = live.clone();
                tokio::spawn(async move { finish_download(&live, &guid, &name, Some(&session), None).await; });
            }
        }
        // Don't block Chrome events behind a disk sync. Coalesce changes
        // during a write and flush once more before stopping Chrome.
        let saving = Arc::downgrade(&live);
        let stopped = live.pipe.stopping();
        let checkpoint = live.checkpoint.clone();
        tokio::spawn(async move {
            // Chrome doesn't always announce script-only title changes.
            // One read covers every page and viewer, including the overview.
            let mut titles = tokio::time::interval(Duration::from_secs(2));
            titles.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => break,
                    _ = checkpoint.notified() => {
                        let Some(live) = saving.upgrade() else { break };
                        live.save_pages().await;
                    }
                    _ = titles.tick() => {
                        let Some(live) = saving.upgrade() else { break };
                        if live.tabs.lock().await.viewers > 0 && live.refresh_targets().await.is_ok() {
                            live.publish().await;
                        }
                    }
                }
            }
        });
        let follow = Arc::downgrade(&live);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if let Some(live) = follow.upgrade() {
                            live.event(event).await;
                        } else {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(live) = follow.upgrade() {
                            // What was missed may have opened, closed or finished loading a tab: each
                            // is followed again, and viewers are told how the tabs stand.
                            for target in live.refresh_targets().await.unwrap_or_default() {
                                let _ = live.attach(&target.target_id).await;
                            }
                            live.tabs.lock().await.loading.clear();
                            live.publish().await;
                            live.changed.notify_waiters();
                            // A file request held in what was missed would wait for good: let go
                            // of what's held, and hold what comes next again. A preview can't be
                            // safely re-held after missing its events: close it instead of ever
                            // disabling its rules.
                            let (previews, sessions): (Vec<String>, Vec<String>) = {
                                let tabs = live.tabs.lock().await;
                                let previews = tabs.preview_targets.keys().cloned().collect();
                                let pages = tabs
                                    .attached
                                    .iter()
                                    .filter(|(target, _)| tabs.preview_folder_for(target).is_none())
                                    .map(|(_, session)| session.clone());
                                let frames = tabs
                                    .frame_sessions
                                    .iter()
                                    .filter(|(_, target)| tabs.preview_folder_for(target).is_none())
                                    .map(|(session, _)| session.clone());
                                (previews, pages.chain(frames).collect())
                            };
                            for target in previews {
                                let _ = live.close_page(&target).await;
                            }
                            for session in sessions {
                                let _ = live.pipe.call("Fetch.disable", json!({}), Some(&session)).await;
                                let _ = live.hold_files(&session, None).await;
                            }
                        } else {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let ready = async {
            files::write_secret(
                &live.home.join("run/browser.pid"),
                live.pipe.pid().to_string().as_bytes(),
            )?;
            live.asks.clear();
        live.pipe
            .call("Target.setDiscoverTargets", json!({"discover":true}), None)
            .await?;
        live.pipe.call("Browser.setDownloadBehavior",json!({"behavior":"allowAndName","downloadPath":live.download_staging,"eventsEnabled":true}),None).await?;
        for target in live.refresh_targets().await? {
            let _ = live.attach(&target.target_id).await;
        }
        // Pause every new page target before it loads so a preview's popups can be refused
        // whatever their opener, and ordinary tabs start with file interception.
        live.pipe
            .call(
                "Target.setAutoAttach",
                json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}),
                None,
            )
            .await?;
        Ok::<(), io::Error>(())
        }.await;
        if let Err(error) = ready {
            live.pipe.stop_and_wait().await;
            let _ = files::remove_file_synced(&live.home.join("run/browser.pid"));
            return Err(error);
        }
        live.clear_pending().await;
        live.reopen().await;
        live.follow_tasks();
        Ok(live)
    }
    fn tell(&self, method: &str, params: Value) {
        let _ = self.events.send(json!({"method":method,"params":params}));
    }
    async fn refresh_targets(&self) -> io::Result<Vec<Target>> {
        // Serialize the enumeration and application with target events and other
        // refreshes; an earlier snapshot must not overwrite a newly created tab.
        let mut state = self.tabs.lock().await;
        let answer = self.pipe.call("Target.getTargets", json!({}), None).await?;
        let targets: Vec<Target> =
            serde_json::from_value(answer["targetInfos"].clone()).map_err(io::Error::other)?;
        let mut targets: Vec<_> = targets
            .into_iter()
            .filter(|t| t.kind == "page" && !state.closing.contains(&t.target_id))
            .collect();
        // The keeper's tab numbering is insertion order, not Chrome's unspecified enumeration order.
        let order: HashMap<_, _> = state
            .targets
            .iter()
            .enumerate()
            .map(|(i, t)| (t.target_id.as_str(), i))
            .collect();
        targets.sort_by_key(|t| {
            order
                .get(t.target_id.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
        let open: HashSet<_> = targets.iter().map(|t| t.target_id.as_str()).collect();
        state.attached.retain(|key, _| open.contains(key.as_str()));
        state.claims.retain(|key, _| open.contains(key.as_str()));
        // Target.getTargets may predate a concurrent panel creation. Ownership
        // ends only on an actual target destruction or a successful close.
        state.held.retain(|key, _| open.contains(key.as_str()));
        // (The page in use closed: what opened it, read before its fact goes.)
        let closed = match state.active.as_deref() {
            Some(id) if open.contains(id) => None,
            Some(id) => Some((
                state
                    .targets
                    .iter()
                    .find(|t| t.target_id == id)
                    .and_then(|t| t.opener_id.clone()),
                state.panel_tabs.get(id).map(|tab| tab.group.clone()),
            )),
            None => Some((None, None)),
        };
        for target in &targets {
            state.inherit(target);
        }
        state.targets = targets.clone();
        if let Some((opener, panel)) = closed {
            state.active = state.after(opener, panel.as_deref());
        }
        Ok(targets)
    }
    /// Disables WebRTC only in preview pages and frames, before any of their scripts run.
    async fn install_preview_script(&self, session: &str) -> io::Result<()> {
        self.pipe
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": PREVIEW_NO_WEBRTC}),
                Some(session),
            )
            .await
            .map(drop)
    }
    /// Only intercept documents when a tool has address rules. Chrome pauses
    /// the redirected request before contacting its new destination.
    async fn hold_documents(&self, session: &str) -> io::Result<()> {
        if self.preview_rules.lock().unwrap_or_else(|e| e.into_inner()).contains_key(session) {
            return Ok(());
        }
        self.pipe.call("Fetch.enable", json!({"patterns":[
            {"urlPattern":"file://*"}, {"urlPattern":"*","resourceType":"Document"}
        ]}), Some(session)).await.map(drop)
    }

    /// Holds each request of page or frame `session` for a look (`Fetch.requestPaused`). A preview
    /// holds every request (to block loopback and files outside its folder); any other holds only
    /// `file://` requests for Kuvo's own secret places.
    async fn hold_files(&self, session: &str, preview: Option<&Path>) -> io::Result<()> {
        if let Some(folder) = preview {
            self.preview_rules
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session.to_owned(), folder.to_path_buf());
            self.pipe
                .call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}), Some(session))
                .await
                .map(drop)
        } else {
            self.preview_rules
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(session);
            self.pipe
                .call("Fetch.enable", json!({"patterns":[{"urlPattern":"file://*"}]}), Some(session))
                .await
                .map(drop)
        }
    }
    // A load handler can replace the navigation entry before even the first
    // getNavigationHistory reply. Capture the title in the loading document,
    // in an isolated world where the site can't call the binding itself.
    async fn bind_visit_title(&self, session: &str) -> io::Result<()> {
        self.pipe
            .call(
                "Runtime.addBinding",
                json!({"name":"kuvoVisitTitle","executionContextName":"kuvo-history"}),
                Some(session),
            )
            .await
            .map(drop)
    }
    async fn watch_visit_titles(&self, session: &str) -> io::Result<()> {
        self.bind_visit_title(session).await?;
        let source = r#"
            if (window === top && /^https?:$/.test(location.protocol)) {
                addEventListener("load", event => {
                    if (event.isTrusted && document.title)
                        globalThis.kuvoVisitTitle?.(JSON.stringify([location.href, document.title.slice(0, 1024)]));
                }, {capture: true, once: true});
            }
        "#;
        self.pipe
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"worldName":"kuvo-history","source":source}),
                Some(session),
            )
            .await
            .map(drop)
    }
    async fn attach(&self, target: &str) -> io::Result<Page> {
        self.attach_page(target, None).await
    }

    async fn attach_page(&self, target: &str, paused: Option<&str>) -> io::Result<Page> {
        // A viewer and the auto-attach event can arrive in either order. Both
        // must use the same protected session, even if the viewer got here first.
        let (setup, preview) = {
            let mut tabs = self.tabs.lock().await;
            if let Some(id) = tabs.attached.get(target).cloned() {
                drop(tabs);
                if let Some(session) = paused {
                    self.pipe
                        .call("Runtime.runIfWaitingForDebugger", json!({}), Some(session))
                        .await?;
                }
                return Ok(Page {
                    target: target.into(),
                    session: id,
                });
            }
            let setup = tabs.attaching.entry(target.into()).or_default().clone();
            (setup, tabs.preview_folder_for(target))
        };
        let id = setup
            .protected
            .get_or_try_init(|| async {
                let id = match paused {
                    Some(session) => session.to_owned(),
                    None => self
                        .pipe
                        .call(
                            "Target.attachToTarget",
                            json!({"targetId":target,"flatten":true}),
                            None,
                        )
                        .await?["sessionId"]
                        .as_str()
                        .ok_or_else(|| io::Error::other("Couldn't attach to the page."))?
                        .to_owned(),
                };
                let documents = self.file_rules.lock().unwrap_or_else(|e| e.into_inner())
                    .get(&id).is_some_and(|(_, rules)| rules.resources.holds("webfetch"));
                if documents && preview.is_none() {
                    self.hold_documents(&id).await?;
                } else {
                    self.hold_files(&id, preview.as_deref()).await?;
                }
                Ok::<_, io::Error>(id)
            })
            .await;
        let id = match id {
            Ok(id) => id,
            Err(error) => {
                if paused.is_some() {
                    // Never run a new page without its file rules.
                    let _ = self
                        .pipe
                        .call("Target.closeTarget", json!({"targetId":target}), None)
                        .await;
                }
                return Err(error);
            }
        };
        if let Some(session) = paused {
            // Queue the client hints first. On a new form target Chrome
            // answers the override only once the renderer has been resumed.
            let (identity, resumed) = tokio::join!(biased;
                self.pipe.set_page_identity(id),
                self.pipe.call("Runtime.runIfWaitingForDebugger", json!({}), Some(session)),
            );
            resumed?;
            if let Err(error) = identity {
                eprintln!("Couldn't name a page as Chrome: {error}");
            }
        }
        let _guard = setup.renderer.lock().await;
        if !self.tabs.lock().await.attached.contains_key(target) {
            self.pipe.call("Page.enable", json!({}), Some(id)).await?;
            if preview.is_some() {
                self.install_preview_script(id).await?;
            }
            // A paused page got the client hints with its resume command.
            let dressed = if paused.is_some() {
                self.pipe.work_area(id).await
            } else {
                self.pipe.present_as_chrome(id).await
            };
            if let Err(error) = dressed {
                eprintln!("Couldn't name a page as Chrome: {error}");
            }
            self.pipe
                .call(
                    "Page.setInterceptFileChooserDialog",
                    json!({"enabled":true}),
                    Some(id),
                )
                .await?;
            self.install_passkeys(id).await?;
            if preview.is_none() {
                let _ = self.watch_visit_titles(id).await;
            }
            let mut tabs = self.tabs.lock().await;
            tabs.attaching.remove(target);
            if !tabs.open(target) {
                return Err(io::Error::other("That page is closed."));
            }
            tabs.attached.insert(target.to_owned(), id.clone());
        }
        Ok(Page {
            target: target.into(),
            session: id.clone(),
        })
    }
    async fn use_page(&self, target: &str, session: Option<&str>) -> io::Result<Page> {
        if session.is_some() && !self.tabs.lock().await.available_to(target, session) {
            return Err(io::Error::other("That tab isn’t available to this conversation."));
        }
        let p = self.attach(target).await?;
        let _ = self
            .pipe
            .call("Target.activateTarget", json!({"targetId":target}), None)
            .await;
        let mut tabs = self.tabs.lock().await;
        // It may have closed meanwhile: a closed page is never the one in use.
        if !tabs.open(target) {
            return Err(io::Error::other("That page is closed."));
        }
        if session.is_some() && !tabs.available_to(target, session) {
            return Err(io::Error::other("That tab isn’t available to this conversation."));
        }
        let changed = tabs.active.as_deref() != Some(target);
        tabs.active = Some(target.into());
        if let Some(session) = session {
            tabs.use_for_session(target, session);
        }
        drop(tabs);
        self.publish().await;
        if changed {
            let mut params =
                json!({"targetId":target,"by":if session.is_some(){"agent"}else{"user"}});
            if let Some(session) = session {
                params["session"] = json!(session);
            }
            self.tell("Kuvo.activeChanged", params);
        }
        Ok(p)
    }
    async fn create_target(&self) -> io::Result<String> {
        let created = self
            .pipe
            .call(
                "Target.createTarget",
                json!({"url":"about:blank","newWindow":true}),
                None,
            )
            .await?;
        created["targetId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("Couldn't open a tab."))
    }
    async fn create(&self, session: Option<&str>) -> io::Result<Page> {
        let id = self.create_target().await?;
        self.refresh_targets().await?;
        self.use_page(&id, session).await
    }
    /// A tab in a fresh Chrome browser context of its own (no profile cookies or sign-ins), for a
    /// local HTML preview whose page may read only `folder`.
    async fn create_preview_target(&self, folder: &Path) -> io::Result<String> {
        let created = self
            .pipe
            .call(
                "Target.createBrowserContext",
                json!({
                    "proxyServer": "http://127.0.0.1:9",
                    "proxyBypassList": "<-loopback>"
                }),
                None,
            )
            .await?;
        let context = created["browserContextId"]
            .as_str()
            .ok_or_else(|| io::Error::other("Couldn't open a private browser context."))?
            .to_owned();
        {
            let mut tabs = self.tabs.lock().await;
            tabs.preview_contexts
                .insert(context.clone(), folder.to_path_buf());
            tabs.preview_awaiting.insert(context.clone());
        }
        let created = self
            .pipe
            .call(
                "Target.createTarget",
                json!({"url":"about:blank","browserContextId":context,"newWindow":true}),
                None,
            )
            .await;
        let target = match created
            .as_ref()
            .ok()
            .and_then(|created| created["targetId"].as_str())
        {
            Some(target) => target.to_owned(),
            None => {
                let mut tabs = self.tabs.lock().await;
                tabs.preview_contexts.remove(&context);
                tabs.preview_awaiting.remove(&context);
                tabs.preview_roots.remove(&context);
                drop(tabs);
                let _ = self
                    .pipe
                    .call(
                        "Target.disposeBrowserContext",
                        json!({"browserContextId":context}),
                        None,
                    )
                    .await;
                return Err(created.err().unwrap_or_else(|| {
                    io::Error::other("Couldn't open a private browser tab.")
                }));
            }
        };
        {
            let mut tabs = self.tabs.lock().await;
            tabs.preview_awaiting.remove(&context);
            tabs.preview_roots
                .entry(context.clone())
                .or_insert_with(|| target.clone());
            tabs.preview_targets.insert(
                target.clone(),
                PreviewTarget {
                    context,
                    folder: folder.to_path_buf(),
                },
            );
        }
        Ok(target)
    }
    async fn close_page(&self, id: &str) -> io::Result<()> {
        self.close_page_if(id, |_| true).await
    }

    async fn close_page_if(&self, id: &str, allowed: impl FnOnce(&Tabs) -> bool) -> io::Result<()> {
        // Keep the browser alive when its last visible tab closes.
        let last = {
            let mut tabs = self.tabs.lock().await;
            if !tabs.open(id) || !allowed(&tabs) {
                return Ok(());
            }
            tabs.closing.insert(id.to_owned());
            !tabs.targets.iter().any(|target| tabs.open(&target.target_id))
        };
        if last && let Err(error) = self.create_target().await {
            self.tabs.lock().await.closing.remove(id);
            return Err(error);
        }
        if let Err(error) = self
            .pipe
            .call("Target.closeTarget", json!({"targetId":id}), None)
            .await
        {
            self.tabs.lock().await.closing.remove(id);
            // (A page that closed itself first is closed, as asked.)
            if self.refresh_targets().await?.iter().any(|t| t.target_id == id) {
                return Err(error);
            }
        }
        let dispose = {
            let mut tabs = self.tabs.lock().await;
            let context = tabs.preview_targets.get(id).map(|preview| preview.context.clone());
            tabs.forget(id);
            context.filter(|context| {
                tabs.preview_targets
                    .values()
                    .all(|preview| preview.context != *context)
                    && tabs.preview_contexts.remove(context).is_some()
            })
        };
        if let Some(context) = dispose {
            let mut tabs = self.tabs.lock().await;
            tabs.preview_roots.remove(&context);
            tabs.preview_awaiting.remove(&context);
            drop(tabs);
            let _ = self
                .pipe
                .call(
                    "Target.disposeBrowserContext",
                    json!({"browserContextId":context}),
                    None,
                )
                .await;
        }
        self.publish().await;
        Ok(())
    }
    async fn choose(
        &self,
        session: Option<&str>,
        access: &Access,
        permit: &mut Option<tokio::sync::OwnedSemaphorePermit>,
    ) -> io::Result<Page> {
        let until = Instant::now() + Duration::from_secs(600);
        // (A tab that closes while it's waited for, like a sign-in window the user finished in,
        // isn't the one to use: the choice is made again.)
        while let Some(id) = self.pick(session, access).await? {
            if self.given_back(&id, until, permit).await? {
                return self.use_page(&id, session).await;
            }
        }
        if permit.is_none() {
            *permit = Some(self.turn.clone().acquire_owned().await.map_err(io::Error::other)?);
        }
        self.create(session).await
    }
    /// The open tab `session` goes on in, where there's one it may use.
    async fn pick(&self, session: Option<&str>, access: &Access) -> io::Result<Option<String>> {
        let _gate = self.panel_gate.lock().await;
        let targets = self.refresh_targets().await?;
        let state = self.tabs.lock().await;
        let chosen = session
            .and_then(|session| state.borrowed.get(session))
            .filter(|id| state.open(id) && state.available_to(id, session))
            .cloned()
            .or_else(|| tabs::last_page(&state.claims, session?))
            .or_else(|| state.shared_page(session?).map(str::to_owned))
            .or_else(|| state.active.clone());
        Ok(chosen.filter(|id| {
            state.available_to(id, session)
                && targets.iter().find(|t| t.target_id == *id)
                    .is_some_and(|t| access.outside(&t.url).is_none())
        }))
    }
    /// Waits until the user doesn't have tab `id`, with the turn to use it: false once it's closed.
    async fn given_back(
        &self,
        id: &str,
        until: Instant,
        permit: &mut Option<tokio::sync::OwnedSemaphorePermit>,
    ) -> io::Result<bool> {
        loop {
            let ready = self.changed.notified();
            let (open, held) = {
                let tabs = self.tabs.lock().await;
                (tabs.open(id), tabs.held.contains_key(id))
            };
            if !open {
                return Ok(false);
            }
            if !held {
                if permit.is_some() {
                    return Ok(true);
                }
                *permit = Some(self.turn.clone().acquire_owned().await.map_err(io::Error::other)?);
                continue;
            }
            permit.take();
            if tokio::time::timeout_at(until, ready).await.is_err() {
                return Err(io::Error::other("The user still has this tab. Carry on without it."));
            }
        }
    }
    async fn page_facts(&self) -> Value {
        let state = self.tabs.lock().await;
        let pages:Vec<_>=state.targets.iter().map(|target|{
            let id=&target.target_id;
            let (back,forward)=state.history.get(id).copied().unwrap_or_default();
            let mut seen=json!({"targetId":id,"url":target.url,"title":target.title,"opener":target.opener_id,"session":state.claims.get(id).map(|c|&c.session),"loading":state.loading.contains_key(id),"canGoBack":back,"canGoForward":forward,"working":state.working.contains_key(id),"held":state.held.contains_key(id)});
            seen["pinned"]=json!(state.pinned.contains(id));
            seen["placeholder"]=json!(target.url=="about:blank" && !state.claims.contains_key(id) && !state.panel_tabs.contains_key(id) && target.opener_id.is_none());
            seen["label"]=json!(kuvo_protocol::browser::page_label(&target.title,&target.url));
            if let Some(panel)=state.panel_tabs.get(id){seen["panel"]=json!(panel.group);seen["panelTab"]=json!(panel.id);}
            if let Some(dialog)=state.dialogs.get(id){seen["dialog"]=dialog.clone();}seen
        }).collect();
        json!({"active":state.active,"pages":pages})
    }
    async fn publish(&self) {
        let mut last = self.last_pages.lock().await;
        let pages = self.page_facts().await;
        if last.as_ref() != Some(&pages) {
            self.tell("Kuvo.pages", pages.clone());
            *last = Some(pages);
        }
        self.checkpoint.notify_one();
    }
    async fn navigation_state(&self, p: &Page) {
        self.learn_history(p, None).await;
        let _ = self.refresh_targets().await;
        self.publish().await;
    }
    /// Whether the page has somewhere to go back and forward to now.
    async fn learn_history(&self, p: &Page, committed: Option<&str>) {
        if let Ok(history) = self
            .pipe
            .call_for(
                "Page.getNavigationHistory",
                json!({}),
                Some(&p.session),
                Duration::from_secs(2),
            )
            .await
        {
            let index = history["currentIndex"].as_u64().unwrap_or(0);
            let length = history["entries"].as_array().map_or(1, Vec::len) as u64;
            let mut tabs = self.tabs.lock().await;
            let current = &history["entries"][index as usize];
            if current["transitionType"] == "form_submit" {
                tabs.restore_urls.remove(&p.target);
            }
            // A page can leave again in its load handler. Keep the title
            // Chrome reported at commit for that visit, even after a redirect.
            if let Some(title) = current["title"].as_str().filter(|title| !title.is_empty())
                && let Some(url) = current["url"].as_str()
                && let Some(target) = tabs.targets.iter_mut().find(|tab| tab.target_id == p.target)
                && (target.url == url || committed == Some(url))
            {
                // frameNavigated can precede the target's address change.
                target.url = url.to_owned();
                target.title = title.to_owned();
            }
            tabs.history
                .insert(p.target.clone(), (index > 0, index + 1 < length));
        }
    }
    async fn event(self: &Arc<Self>, event: pipe::Event) {
        let (target, frame_page) = if let Some(session) = event.session_id.as_ref() {
            let tabs = self.tabs.lock().await;
            (
                tabs.attached
                    .iter()
                    .find(|(_, id)| *id == session)
                    .map(|(target, _)| target.clone()),
                tabs.frame_sessions.get(session).cloned(),
            )
        } else {
            (None, None)
        };
        match event.method.as_str() {
            "Target.attachedToTarget" => {
                let info_type = event.params["targetInfo"]["type"].as_str().unwrap_or_default();
                let child_target = event.params["targetInfo"]["targetId"].as_str().map(str::to_owned);
                let parent = target.or(frame_page);
                let mut preview = None;
                let mut own_preview = false;
                {
                    let mut tabs = self.tabs.lock().await;
                    if let Some(context) = event.params["targetInfo"]["browserContextId"].as_str()
                        && let Some(folder) = tabs.preview_contexts.get(context).cloned()
                    {
                        preview = Some(folder.clone());
                        if tabs
                            .preview_roots
                            .get(context)
                            .is_some_and(|root| Some(root.as_str()) == child_target.as_deref())
                        {
                            own_preview = true;
                        } else if info_type == "page"
                            && tabs.preview_roots.get(context).is_none()
                            && tabs.preview_awaiting.remove(context)
                            && let Some(child) = &child_target
                        {
                            tabs.preview_roots.insert(context.to_owned(), child.clone());
                            tabs.preview_targets.insert(
                                child.clone(),
                                PreviewTarget { context: context.to_owned(), folder },
                            );
                            own_preview = true;
                        }
                    }
                    if preview.is_none()
                        && let Some(parent) = &parent
                    {
                        preview = tabs.preview_folder_for(parent);
                    }
                }
                if preview.is_none() {
                    preview = event.session_id.as_deref().and_then(|session| {
                        self.preview_rules
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(session)
                            .cloned()
                    });
                }
                if info_type == "page" && preview.is_some() && !own_preview {
                    // A popup or new page in a preview's context never runs: close it before it
                    // can ask for anything, whatever its opener.
                    if let Some(child) = child_target.as_deref() {
                        let _ = self
                            .pipe
                            .call("Target.closeTarget", json!({"targetId":child}), None)
                            .await;
                    }
                    return;
                }
                if let Some(session) = event.params["sessionId"].as_str() {
                    if info_type == "iframe" {
                        if let Some(parent) = &parent {
                            self.tabs
                                .lock()
                                .await
                                .frame_sessions
                                .insert(session.into(), parent.clone());
                        }
                        // A frame of another site is its own process: it isn't dressed with its page.
                        let _ = self.pipe.present_as_chrome(session).await;
                        let _ = self
                            .pipe
                            .call("Page.enable", json!({}), Some(session))
                            .await;
                        if preview.is_some() {
                            let _ = self.install_preview_script(session).await;
                        }
                        let _ = self.hold_files(session, preview.as_deref()).await;
                        let _ = self.install_passkeys(session).await;
                    } else if preview.is_some() && info_type != "page" {
                        // A worker (or other child) of a preview holds its own workers and file
                        // rules before it runs.
                        let _ = self
                            .pipe
                            .call(
                                "Target.setAutoAttach",
                                json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}),
                                Some(session),
                            )
                            .await;
                        let _ = self.hold_files(session, preview.as_deref()).await;
                    }
                    if event.params["waitingForDebugger"] == true {
                        if info_type == "page" {
                            if let Some(child) = child_target {
                                // A click can create a new top-level page. The
                                // opener's step owns its first request too.
                                if let Some(opener) = event.params["targetInfo"]["openerId"].as_str() {
                                    let mut active = self.file_rules.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some((_, rules)) = active.values().find(|(target, _)| target == opener).cloned() {
                                        active.insert(session.to_owned(), (child.clone(), rules));
                                    }
                                }
                                // A renderer can wait for its first file request. Leave
                                // this loop free to handle Fetch.requestPaused.
                                let live = self.clone();
                                let session = session.to_owned();
                                tokio::spawn(async move {
                                    let _ = live.attach_page(&child, Some(&session)).await;
                                });
                            }
                            return;
                        }
                        let _ = self
                            .pipe
                            .call("Runtime.runIfWaitingForDebugger", json!({}), Some(session))
                            .await;
                    }
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(session) = event.params["sessionId"].as_str() {
                    self.tabs.lock().await.frame_sessions.remove(session);
                    self.file_rules.lock().unwrap_or_else(|e| e.into_inner()).remove(session);
                    self.preview_rules
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(session);
                }
            }
            "Runtime.bindingCalled" if event.params["name"] == "kuvoVisitTitle" => {
                // Only enrich the existing tab. The normal load event remains
                // the single source of visits and their addresses.
                if let Some(id) = target
                    && let Some(payload) = event.params["payload"].as_str()
                    && let Ok((url, title)) = serde_json::from_str::<(String, String)>(payload)
                    && let Some(tab) = self
                        .tabs
                        .lock()
                        .await
                        .targets
                        .iter_mut()
                        .find(|tab| tab.target_id == id && tab.url == url)
                {
                    tab.title = title;
                }
            }
            "Runtime.bindingCalled" if event.params["name"] == passkeys::BINDING => {
                if let Some(target) = target.or(frame_page) {
                    self.passkey_asked(&target).await;
                }
            }
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                if let Ok(mut target) =
                    serde_json::from_value::<Target>(event.params["targetInfo"].clone())
                    && target.kind == "page"
                {
                    let id = target.target_id.clone();
                    let mut tabs = self.tabs.lock().await;
                    if tabs.closing.contains(&id) {
                        return;
                    }
                    // Any page in a preview context that isn't that context's own preview target
                    // (a popup, with or without an opener) is closed before it can load.
                    if let Some(context) = target.browser_context_id.clone()
                        && let Some(folder) = tabs.preview_contexts.get(&context).cloned()
                    {
                        let own = tabs
                            .preview_roots
                            .get(&context)
                            .is_some_and(|root| *root == id);
                        if own {
                            tabs.preview_targets.entry(id.clone()).or_insert(PreviewTarget {
                                context,
                                folder,
                            });
                        } else if tabs.preview_roots.get(&context).is_none()
                            && tabs.preview_awaiting.remove(&context)
                        {
                            tabs.preview_roots.insert(context.clone(), id.clone());
                            tabs.preview_targets.insert(
                                id.clone(),
                                PreviewTarget { context, folder },
                            );
                        } else {
                            drop(tabs);
                            let _ = self
                                .pipe
                                .call("Target.closeTarget", json!({"targetId":id}), None)
                                .await;
                            return;
                        }
                    }
                    // A tab not kept may be closed already, its closing still to be told: an older
                    // fact doesn't bring it back. (A Chrome too busy to say is taken at its word.)
                    if !tabs.open(&id)
                        && let Err(error) = self.ask_target(&id).await
                        && error.kind() != io::ErrorKind::TimedOut
                    {
                        return;
                    }
                    // A fact may be older than a title already asked for (`learn_title`,
                    // `refresh_targets`): the one sent as a page commits names the address in place
                    // of a title not read yet. For the address the tab is at, Chrome's title now,
                    // else the one known.
                    if event.method == "Target.targetInfoChanged"
                        && let Some(known) = tabs
                            .targets
                            .iter()
                            .find(|old| old.target_id == id && old.url == target.url)
                            .map(|old| old.title.clone())
                    {
                        target.title = match self.target_now(&id).await {
                            Some(now) if now.url == target.url => now.title,
                            _ => known,
                        };
                    }
                    if tabs
                        .passkeys
                        .get(&id)
                        .is_some_and(|host| Some(host) != page::host_of(&target.url).as_ref())
                    {
                        tabs.passkeys.remove(&id);
                        self.tell("Kuvo.passkeyCleared", json!({"targetId":id}));
                    }
                    if let Some(old) = tabs
                        .targets
                        .iter_mut()
                        .find(|old| old.target_id == target.target_id)
                    {
                        *old = target;
                    } else {
                        if tabs.active.is_none() {
                            tabs.active = Some(target.target_id.clone());
                        }
                        tabs.inherit(&target);
                        if target.opener_id.is_some() && target.opener_id == tabs.active {
                            tabs.active = Some(id.clone());
                        }
                        tabs.targets.push(target);
                    }
                    drop(tabs);
                    self.publish().await;
                    self.changed.notify_waiters();
                }
            }
            "Target.targetDestroyed" => {
                if let Some(id) = event.params["targetId"].as_str() {
                    let mut tabs = self.tabs.lock().await;
                    let sessions: Vec<String> = tabs
                        .attached
                        .get(id)
                        .cloned()
                        .into_iter()
                        .chain(
                            tabs.frame_sessions
                                .iter()
                                .filter(|(_, page)| *page == id)
                                .map(|(session, _)| session.clone()),
                        )
                        .collect();
                    let context = tabs.preview_targets.get(id).map(|preview| preview.context.clone());
                    tabs.forget(id);
                    let dispose = context.filter(|context| {
                        tabs.preview_targets
                            .values()
                            .all(|preview| preview.context != *context)
                    });
                    if let Some(context) = &dispose {
                        tabs.preview_contexts.remove(context);
                        tabs.preview_roots.remove(context);
                        tabs.preview_awaiting.remove(context);
                    }
                    tabs.closing.remove(id);
                    tabs.loading.remove(id);
                    tabs.history.remove(id);
                    tabs.dialogs.remove(id);
                    tabs.seen.remove(id);
                    tabs.held.remove(id);
                    tabs.hold_macs.remove(id);
                    tabs.frame_sessions.retain(|_, page| page != id);
                    if tabs.passkeys.remove(id).is_some() {
                        self.tell("Kuvo.passkeyCleared", json!({"targetId":id}));
                    }
                    tabs.working.remove(id);
                    tabs.uploads.remove(id);
                    tabs.choosers.remove(id);
                    tabs.sizes.remove(id);
                    tabs.zooms.remove(id);
                    tabs.viewer_sizes.retain(|_, viewer| viewer.target != id);
                    tabs.frames.retain(|_, target| target != id);
                    tabs.notes.remove(id);
                    drop(tabs);
                    self.asks.page_closed(id);
                    {
                        let mut rules = self
                            .preview_rules
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        for session in sessions {
                            rules.remove(&session);
                        }
                    }
                    if let Some(context) = dispose {
                        let _ = self
                            .pipe
                            .call(
                                "Target.disposeBrowserContext",
                                json!({"browserContextId":context}),
                                None,
                            )
                            .await;
                    }
                    self.publish().await;
                    self.changed.notify_waiters();
                }
            }
            "Page.frameNavigated" => {
                if (target.is_some() || frame_page.is_some())
                    && let Some(session) = event.session_id.as_deref()
                {
                    // Rebind the new renderer without delaying title reads. Chrome
                    // can defer the binding replies until after the next commit.
                    let page = target.is_some()
                        && event.params["frame"]["parentId"].is_null()
                        && event.params["frame"]["url"].as_str().is_some_and(|url| {
                            url.starts_with("https://") || url.starts_with("http://")
                        });
                    let live = self.clone();
                    let session = session.to_owned();
                    tokio::spawn(async move {
                        if page {
                            let _ = tokio::join!(
                                live.bind_visit_title(&session),
                                live.bind_passkeys(&session)
                            );
                        } else {
                            let _ = live.bind_passkeys(&session).await;
                        }
                    });
                }
                if let Some(target) = target
                    && let Some(frame) = event.params["frame"]["id"].as_str()
                {
                    let mut tabs = self.tabs.lock().await;
                    tabs.frames.insert(frame.to_owned(), target.clone());
                    tabs.choosers.remove(&target);
                    let whole = event.params["frame"]["parentId"].is_null();
                    if whole && let Some(frames) = tabs.loading.get_mut(&target) {
                        // The page before's frames went with it.
                        frames.retain(|loading| loading == frame);
                        if frames.is_empty() {
                            tabs.loading.remove(&target);
                        }
                    }
                    drop(tabs);
                    if whole {
                        let address = event.params["frame"]["url"].as_str().unwrap_or_default();
                        self.zoom_for(&target, address).await;
                        // (Beside the events: Chrome can hold its answers until they're read.)
                        let (live, page) = (self.clone(), target.clone());
                        tokio::spawn(async move { live.resize(&page, view::Resize::Viewer).await });
                    }
                    // A link followed in the page moves its history as an address typed does.
                    if whole && let Some(session) = event.session_id {
                        self.learn_history(
                            &Page {
                                target: target.clone(),
                                session,
                            },
                            event.params["frame"]["url"].as_str(),
                        )
                        .await;
                        self.publish().await;
                    }
                    self.dirty(&target);
                }
            }
            "Page.navigatedWithinDocument" => {
                if let Some(target) = target
                    && let Some(session) = event.session_id
                {
                    self.fit_soon(&target, view::CHANGED);
                    self.learn_history(&Page { target, session }, None).await;
                    self.publish().await;
                }
            }
            "Page.frameAttached" => {
                if let Some(target) = target
                    && let Some(frame) = event.params["frameId"].as_str()
                {
                    self.tabs
                        .lock()
                        .await
                        .frames
                        .insert(frame.to_owned(), target);
                }
            }
            "Page.frameDetached" => {
                if let Some(frame) = event.params["frameId"].as_str() {
                    self.tabs.lock().await.frames.remove(frame);
                    if let Some(target) = target {
                        self.stopped_loading(&target, frame).await;
                    }
                }
            }
            "Page.frameStartedLoading" => {
                if let Some(target) = target {
                    let frame = event.params["frameId"].as_str().unwrap_or_default();
                    self.tabs
                        .lock()
                        .await
                        .loading
                        .entry(target)
                        .or_default()
                        .insert(frame.to_owned());
                    self.publish().await;
                }
            }
            "Page.frameStoppedLoading" => {
                if let Some(target) = target {
                    self.stopped_loading(&target, event.params["frameId"].as_str().unwrap_or_default())
                        .await;
                }
            }
            "Page.frameRequestedNavigation" => {
                if let Some(id) = &target
                    && event.params["disposition"].as_str().is_none_or(|d| d == "currentTab")
                {
                    match event.params["reason"].as_str() {
                        Some("formSubmissionGet" | "formSubmissionPost") => {
                            self.tabs.lock().await.restore_urls.remove(id);
                            self.save_pages().await;
                        }
                        Some("anchorClick") if event.params["frameId"].as_str() == Some(id.as_str()) => {
                            if let Some(url) = event.params["url"].as_str() {
                                self.tabs.lock().await.restore_urls.insert(id.clone(), url.into());
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(target) = target
                    && let Some(url) = event.params["url"].as_str()
                    && let Ok(parsed) = url::Url::parse(url)
                    && !matches!(
                        parsed.scheme(),
                        "http" | "https" | "file" | "about" | "javascript" | "data" | "blob"
                    )
                {
                    self.tell("Kuvo.external", json!({"targetId":target,"url":url}));
                }
            }
            "Page.domContentEventFired" | "Page.loadEventFired" => {
                if let Some(target) = target {
                    self.fit_soon(&target, view::LOADED);
                    let entry = self.learn_title(&target).await;
                    if event.method == "Page.loadEventFired" {
                        self.tabs.lock().await.loading.remove(&target);
                        if let Some(entry) = entry {
                            self.note_visit(&entry).await;
                        }
                    }
                    self.publish().await;
                }
            }
            "Fetch.requestPaused" => {
                let Some(session) = event.session_id else {
                    return;
                };
                let address = event.params["request"]["url"].as_str().unwrap_or_default();
                // (A frame's request is noted on its page.)
                let target = target.or(frame_page);
                let request = event.params["requestId"].clone();
                let preview = self
                    .preview_rules
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&session)
                    .cloned();
                let parsed = url::Url::parse(address).ok();
                // A preview fails closed: an address it can't parse, or a file address with no
                // path, is refused.
                let malformed = preview.is_some() && preview_request_malformed(parsed.as_ref());
                if malformed {
                    let _ = self
                        .pipe
                        .call(
                            "Fetch.failRequest",
                            json!({"requestId":request,"errorReason":"BlockedByClient"}),
                            Some(&session),
                        )
                        .await;
                    return;
                }
                let file = match parsed.as_ref() {
                    Some(url) if url.scheme() == "file" => match access::local_file_path(url) {
                        Ok(Some(path)) if !path.as_os_str().is_empty() => Some(path),
                        // Another host's file address, or a file address with no path, is refused
                        // before any path lookup or secret check can touch the network.
                        _ => {
                            let _ = self
                                .pipe
                                .call(
                                    "Fetch.failRequest",
                                    json!({"requestId":request,"errorReason":"BlockedByClient"}),
                                    Some(&session),
                                )
                                .await;
                            return;
                        }
                    },
                    Some(_) => None,
                    None => {
                        if preview.is_some() {
                            let _ = self
                                .pipe
                                .call(
                                    "Fetch.failRequest",
                                    json!({"requestId":request,"errorReason":"BlockedByClient"}),
                                    Some(&session),
                                )
                                .await;
                            return;
                        }
                        None
                    }
                };
                let blocked_by_preview = preview.as_ref().is_some_and(|folder| {
                    let network = parsed.as_ref().is_some_and(|url| !preview_scheme_allowed(url));
                    let loopback = parsed.as_ref().is_some_and(access::is_loopback);
                    network
                        || loopback
                        || file.as_ref().is_some_and(|file| !preview_allows(folder, file))
                });
                let active = self.file_rules.lock().unwrap_or_else(|e| e.into_inner()).get(&session).cloned();
                if let Some((id, rules)) = &active
                    && !blocked_by_preview && !file.as_ref().is_some_and(|file| self.secret_places.holds(file))
                    && event.params["resourceType"] == "Document" && event.params["frameId"] == *id
                    && rules.checks_addresses()
                {
                    let permit = rules.requests.clone().read_owned().await;
                    let rules = rules.clone();
                    let address = address.to_owned();
                    let live = self.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let outcome = rules.open(&address).await.and_then(|()| match rules.outside(&address) {
                            Some(file) => Err(rules.refusal(&file)),
                            None => Ok(()),
                        });
                        let (method, params) = match outcome {
                            Err(why) => {
                                let _ = rules.refused.set(why);
                                ("Fetch.failRequest", json!({"requestId":request,"errorReason":"BlockedByClient"}))
                            }
                            Ok(()) => ("Fetch.continueRequest", json!({"requestId":request})),
                        };
                        let _ = live.pipe.call(method, params, Some(&session)).await;
                    });
                    return;
                }
                let outside = active.as_ref().and_then(|(_, rules)| rules.outside(address));
                // One of Kuvo's own secret files: never opened, whoever asked (a person, an agent in
                // any mode, a link or a redirect); the page says why in its place.
                let (method, params) = if let Some(file) = file.as_ref().filter(|file| self.secret_places.holds(file)) {
                    let shown = file.to_string_lossy().into_owned();
                    if let Some(target) = target {
                        self.tabs.lock().await.notes.entry(target).or_default().push(access::secret_note(&shown));
                    }
                    use base64::Engine as _;
                    (
                        "Fetch.fulfillRequest",
                        json!({"requestId":request,"responseCode":200,"responseHeaders":[{"name":"Content-Type","value":"text/html; charset=utf-8"}],"body":base64::engine::general_purpose::STANDARD.encode(access::secret_page(&shown))}),
                    )
                } else if blocked_by_preview {
                    (
                        "Fetch.failRequest",
                        json!({"requestId":request,"errorReason":"BlockedByClient"}),
                    )
                } else if file.is_some() && active.as_ref().is_some_and(|(_, rules)| rules.held(address)) {
                    ("Fetch.failRequest", json!({"requestId":request,"errorReason":"BlockedByClient"}))
                } else if let Some(file) = outside {
                    if let Some(target) = target {
                        self.tabs.lock().await.notes.entry(target).or_default().push(format!("Not loaded: {file}, outside this conversation's folder; this session asks before reading files elsewhere."));
                    }
                    (
                        "Fetch.failRequest",
                        json!({"requestId":request,"errorReason":"BlockedByClient"}),
                    )
                } else {
                    ("Fetch.continueRequest", json!({"requestId":request}))
                };
                let _ = self.pipe.call(method, params, Some(&session)).await;
            }
            "Page.javascriptDialogOpening" => {
                if let Some(target) = target {
                    let mut tabs = self.tabs.lock().await;
                    let agent = tabs
                        .working
                        .get(&target)
                        .copied()
                        .filter(|_| !tabs.held.contains_key(&target));
                    if let Some(accept) = agent {
                        let kind = event.params["type"].as_str().unwrap_or_default();
                        let accept = accept || matches!(kind, "alert" | "beforeunload");
                        tabs.notes.entry(target).or_default().push(format!(
                            "The page showed a dialog: “{}” ({}).",
                            event.params["message"].as_str().unwrap_or_default(),
                            if accept { "accepted" } else { "declined" }
                        ));
                        drop(tabs);
                        let _ = self
                            .pipe
                            .call(
                                "Page.handleJavaScriptDialog",
                                json!({"accept":accept,"promptText":event.params["defaultPrompt"]}),
                                event.session_id.as_deref(),
                            )
                            .await;
                    } else {
                        let mut notice = event.params.clone();
                        notice["targetId"] = json!(target);
                        tabs.dialogs.insert(target, event.params);
                        drop(tabs);
                        self.tell("Kuvo.dialog", notice);
                        self.publish().await;
                    }
                }
            }
            "Page.javascriptDialogClosed" => {
                if let Some(target) = target {
                    self.tabs.lock().await.dialogs.remove(&target);
                    self.publish().await;
                }
            }
            "Page.fileChooserOpened" => {
                if let Some(target) = target
                    && let Some(node) = event.params["backendNodeId"].as_u64()
                {
                    self.tabs.lock().await.choosers.insert(target.clone(), node);
                    self.tell(
                        "Kuvo.fileChooser",
                        json!({"targetId":target,"mode":event.params["mode"]}),
                    );
                }
            }
            "Browser.downloadWillBegin" => {
                if let (Some(guid), Some(name)) = (
                    event.params["guid"].as_str(),
                    event.params["suggestedFilename"].as_str(),
                ) {
                    let mut tabs = self.tabs.lock().await;
                    let target = event.params["frameId"]
                        .as_str()
                        .and_then(|frame| tabs.frames.get(frame).cloned());
                    let target =
                        target.or_else(|| event.params["frameId"].as_str().map(str::to_owned));
                    let whose = |target: &str| {
                        if tabs.held.contains_key(target) {
                            return None;
                        }
                        tabs.claims
                            .get(target)
                            .filter(|claim| {
                                tabs.working.contains_key(target)
                                    || claim.used.elapsed() < Duration::from_secs(120)
                            })
                            .map(|claim| claim.session.clone())
                    };
                    let session = target.as_deref().and_then(|target| {
                        whose(target).or_else(|| {
                            if tabs.held.contains_key(target) {
                                return None;
                            }
                            let opener = tabs
                                .targets
                                .iter()
                                .find(|t| t.target_id == target)?
                                .opener_id
                                .as_deref()?;
                            whose(
                                tabs.frames
                                    .get(opener)
                                    .map(String::as_str)
                                    .unwrap_or(opener),
                            )
                        })
                    });
                    if let Some(id) = &session && let Err(error) = downloads::remember(&self.download_staging, guid, id, name) {
                        eprintln!("Couldn't keep the conversation of a browser download: {error}");
                    }
                    tabs.downloads.insert(guid.into(), Download {
                        name: name.into(),
                        session: session.clone(),
                    });
                    self.tell(
                        "Kuvo.downloading",
                        download_params(name, session.as_deref()),
                    );
                }
            }
            "Browser.downloadProgress" => {
                if let Some(guid) = event.params["guid"].as_str() {
                    let mut tabs = self.tabs.lock().await;
                    if event.params["state"] == "inProgress" {
                        return;
                    }
                    // A canceled progress event does not prove Chrome has abandoned
                    // a closed partial. Only Chrome can safely discard its temporary file.
                    // A resumed download may finish without another begin event.
                    let download = tabs.downloads.remove(guid).or_else(|| {
                        if event.params["state"] != "completed" { return None; }
                        match downloads::owner(&self.download_staging, guid) {
                            Ok(Some((session, name))) => Some(Download { name, session: Some(session) }),
                            Ok(None) => Some(Download { name: guid.into(), session: None }),
                            Err(_) => None, // Unreadable attribution isn't a personal download.
                        }
                    });
                    if let Some(Download { name, session }) = download {
                        drop(tabs);
                        let live = self.clone();
                        let guid = guid.to_owned();
                        tokio::spawn(async move {
                            let file = if event.params["state"] == "completed" {
                                finish_download(&live, &guid, &name, session.as_deref(), event.params["receivedBytes"].as_f64()).await
                            } else { None };
                            let mut tabs = live.tabs.lock().await;
                            if let Some(file) = file {
                                if let Some(session) = &session {
                                    tabs.download_notes
                                        .entry(session.clone())
                                        .or_default()
                                        .push(format!("Downloaded: {}", file.display()));
                                }
                                let mut params = download_params(
                                    file.file_name().and_then(|n| n.to_str()).unwrap_or(&name),
                                    session.as_deref(),
                                );
                                params["path"] = json!(file);
                                params["size"] = event.params["totalBytes"].clone();
                                live.tell("Kuvo.downloaded", params);
                            } else {
                                eprintln!(
                                    "Browser download ended {} ({}/{} bytes) without a kept file",
                                    event.params["state"],
                                    event.params["receivedBytes"],
                                    event.params["totalBytes"]
                                );
                                live.tell(
                                    "Kuvo.downloadFailed",
                                    download_params(&name, session.as_deref()),
                                );
                            }
                        });
                    }
                }
            }
            _ => {}
        }
    }
    /// A frame stopped loading, or left its page: the page loads on while another of its frames does.
    async fn stopped_loading(&self, target: &str, frame: &str) {
        let mut tabs = self.tabs.lock().await;
        let Some(frames) = tabs.loading.get_mut(target) else {
            return;
        };
        frames.remove(frame);
        if frames.is_empty() {
            tabs.loading.remove(target);
            drop(tabs);
            self.publish().await;
        }
    }
    /// A page's own title, kept for its tab: asked once its document is read, after an agent's step
    /// in it, and as viewers connect. Chrome says a title only
    /// when asked: the fact it sends as a page commits names its address in place of a title not
    /// read yet, and none follows when the title is read, or when the page changes it. Asked under
    /// the tabs' lock, so an answer is never applied over a newer one from `refresh_targets`. The
    /// tab's fact, the page whose document was read, or nothing for a tab not kept.
    async fn learn_title(&self, id: &str) -> Option<Target> {
        let mut tabs = self.tabs.lock().await;
        if tabs.closing.contains(id) {
            return None;
        }
        let now = self.target_now(id).await;
        let kept = tabs.targets.iter_mut().find(|t| t.target_id == id)?;
        // Chrome may have moved on already (a page leaving as it loads: no address yet, or the
        // next one's), and the next page has its own commit fact on its way, then is asked again.
        if let Some(now) = now.filter(|now| now.url == kept.url) {
            kept.title = now.title;
        }
        Some(kept.clone())
    }
    /// What Chrome says of a tab now. Asked under the tabs' lock, so a busy Chrome is waited on
    /// briefly: a title can be asked for again, and the tabs' facts can't wait long.
    async fn target_now(&self, id: &str) -> Option<Target> {
        self.ask_target(id).await.ok()
    }
    /// The same, with why where Chrome didn't say: timed out, or it has no such tab.
    async fn ask_target(&self, id: &str) -> io::Result<Target> {
        let answer = self
            .pipe
            .call_for("Target.getTargetInfo", json!({"targetId":id}), None, Duration::from_secs(2))
            .await?;
        serde_json::from_value(answer["targetInfo"].clone()).map_err(io::Error::other)
    }
    async fn note_visit(&self, target: &Target) {
        if self
            .tabs
            .lock()
            .await
            .preview_folder_for(&target.target_id)
            .is_some()
        {
            return;
        }
        if !target.url.starts_with("https://") && !target.url.starts_with("http://") {
            return;
        }
        self.note_history(json!({"url":target.url,"title":target.title,"at":kuvo_store::now_ms()}));
        let Some(origin) = url::Url::parse(&target.url)
            .ok()
            .map(|u| u.origin().ascii_serialization())
        else {
            return;
        };
        if !self
            .icons
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(origin)
        {
            return;
        }
        let p = self
            .tabs
            .lock()
            .await
            .attached
            .get(&target.target_id)
            .cloned()
            .map(|session| Page {
                target: target.target_id.clone(),
                session,
            });
        let Some(p) = p else {
            return;
        };
        let pipe = self.pipe.clone();
        let folder = self.home.join("browser");
        let address = target.url.clone();
        tokio::spawn(async move {
            if let Some(icon) = site_icon(&pipe, &p, &address).await {
                append_history(
                    &folder,
                    json!({"url":address,"icon":icon,"at":kuvo_store::now_ms()}),
                );
            }
        });
    }
    fn note_history(&self, line: Value) {
        append_history(&self.home.join("browser"), line);
    }
    async fn clear_pending(&self) {
        let file = self.home.join("browser/clear-sites.json");
        let hosts: Vec<String> = files::text_of(&file)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if hosts.is_empty() {
            return;
        }
        let active = self.tabs.lock().await.active.clone();
        let Some(active) = active else {
            return;
        };
        let Ok(p) = self.attach(&active).await else {
            return;
        };
        let mut left = Vec::new();
        for host in hosts {
            if !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".:[-]".contains(&b))
            {
                continue;
            }
            let mut ok = true;
            for scheme in ["http", "https"] {
                if self
                    .pipe
                    .call(
                        "Storage.clearDataForOrigin",
                        json!({"origin":format!("{scheme}://{host}"),"storageTypes":"all"}),
                        Some(&p.session),
                    )
                    .await
                    .is_err()
                {
                    ok = false;
                }
            }
            if !ok {
                left.push(host);
            }
        }
        if left.is_empty() {
            let _ = files::remove_file_synced(&file);
        } else {
            let _ = files::write_secret(&file, json!(left).to_string().as_bytes());
        }
    }
    async fn reopen(self: &Arc<Self>) {
        let file = self.home.join("run/pages.json");
        let kept: Vec<Value> = files::text_of(&file)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // Each conversation goes on in the tab it was using, and the page in use is that one again,
        // not the last opened here. (Files from before these were kept name neither.)
        let mut current = Vec::new();
        let mut active = None;
        let mut first_page = true;
        for entry in kept {
            let panel = entry["panel"].as_str().zip(entry["panelTab"].as_str());
            // Older records include form destinations indistinguishable from
            // ordinary addresses. Keep personal tab identity without loading them.
            let Some(url) = entry["url"]
                .as_str()
                .filter(|url| {
                    entry["verifiedAddress"] == true
                        && (url.starts_with("http:")
                            || url.starts_with("https:")
                            || url.starts_with("file:"))
                })
                .or_else(|| panel.map(|_| "about:blank"))
            else {
                continue;
            };
            let session = entry["session"].as_str();
            if let Some(session) = session
                && entry["task"] == true
            {
                // A task which finished while the host was away owns no new pages.
                if self
                    .engine
                    .recovered_queue_turns()
                    .await
                    .is_ok_and(|active| !active.contains(session))
                {
                    continue;
                }
                self.tabs.lock().await.tasks.entry(session.into()).or_default();
            }
            let opening = if first_page {
                first_page = false;
                let first = self.tabs.lock().await.active.clone();
                match first {
                    Some(target) => self.use_page(&target, session).await,
                    None => self.create(session).await,
                }
            } else {
                self.create(session).await
            };
            if let Ok(page) = opening {
                if entry["pinned"] == true {
                    self.tabs.lock().await.pinned.insert(page.target.clone());
                }
                if entry["current"] == true {
                    current.push(page.target.clone());
                }
                if entry["active"] == true {
                    active = Some(page.target.clone());
                }
                if let Some((group, id)) = panel {
                    self.tabs.lock().await.panel_tabs.insert(
                        page.target.clone(),
                        PanelTab {
                            group: group.into(),
                            id: id.into(),
                        },
                    );
                }
                if url != "about:blank" {
                    if let Some(id) = session.filter(|_| panel.is_none()) {
                        self.restore_agent_page(&page, id, url).await;
                    } else {
                        let _ = self.navigate(&page, url).await;
                    }
                }
            }
        }
        let mut tabs = self.tabs.lock().await;
        for target in current {
            if let Some(claim) = tabs.claims.get_mut(&target) {
                claim.used = Instant::now();
            }
        }
        if let Some(active) = active.filter(|id| tabs.open(id)) {
            tabs.active = Some(active);
        }
        drop(tabs);
        let _ = self.refresh_targets().await;
        self.tabs.lock().await.ready = true;
        self.publish().await;
    }
    async fn tidy_tabs(&self, age: Duration) {
        let tabs = self.tabs.lock().await;
        let eligible = |target: &str, claim: &Claim, tabs: &Tabs| {
            claim.used.elapsed() >= age
                && !tabs.in_use(target)
                && if tabs.tasks.contains_key(&claim.session) {
                    !self.keep_for_user(tabs, target, &claim.session, Some(age))
                } else {
                    tabs.targets.len() > 1 && tabs.active.as_deref() != Some(target) && !tabs.seen.contains(target)
                }
        };
        let candidates: Vec<_> = tabs
            .claims
            .iter()
            .filter(|(target, claim)| eligible(target, claim, &tabs))
            .map(|(id, claim)| (id.clone(), claim.clone()))
            .collect();
        drop(tabs);
        if candidates.is_empty() {
            return;
        }
        let Some(running) = self.engine.agent_source().and_then(|source| source.running_changes()) else {
            return;
        };
        let finder = self.engine.work_engine();
        let agent_busy: HashSet<_> = finder
            .agent_sessions()
            .await
            .into_iter()
            .filter(|(_, busy)| *busy)
            .filter_map(|(data, _)| data["id"].as_str().map(str::to_owned))
            .collect();
        for (target, claim) in candidates {
            if agent_busy.contains(&claim.session) {
                continue;
            }
            let _ = self.close_page_if(&target, |tabs| {
                !running.borrow().contains(&claim.session)
                    && tabs.claims.get(&target).is_some_and(|now| {
                        now.used == claim.used && now.session == claim.session && eligible(&target, now, tabs)
                    })
            }).await;
        }
    }
    async fn stop(&self) {
        // A panel create/close can finish after its viewer has disconnected.
        let _gate = self.panel_gate.lock().await;
        self.save_pages().await;
        self.tabs.lock().await.ready = false;
        self.asks.clear();
        // Browser.close acknowledges before Chrome flushes the profile. Let
        // it finish before the process group's fallback sends a signal.
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            self.pipe.call("Browser.close", json!({}), None).await?;
            self.pipe.stopping().cancelled().await;
            Ok::<_, io::Error>(())
        }).await;
        self.pipe.stop_and_wait().await;
        let _ = files::remove_file_synced(&self.home.join("run/browser.pid"));
    }
}
async fn site_icon(pipe: &Pipe, p: &Page, address: &str) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let call = |method: &'static str, params: Value| {
        pipe.call_for(method, params, Some(&p.session), Duration::from_secs(5))
    };
    let tree = call("Page.getFrameTree", json!({})).await.ok()?;
    let frame = tree["frameTree"]["frame"]["id"].clone();
    let world = call(
        "Page.createIsolatedWorld",
        json!({"frameId":frame,"worldName":"kuvo-icons"}),
    )
    .await
    .ok()?;
    let expression = r#"(()=>{const links=[...document.querySelectorAll('link[rel][href]')].filter(l=>/\b(icon|apple-touch-icon)\b/i.test(l.rel)&&!l.type.includes('svg')&&!/\.svg([?#]|$)/i.test(l.href));const icons=links.filter(l=>/\bicon\b/i.test(l.rel)&&!l.rel.includes('apple-touch'));const score=l=>Math.abs((Math.max(0,...l.sizes.value.split(/\s+/).map(n=>parseInt(n)||0))||32)-64);return (icons.length?icons:links).sort((a,b)=>score(a)-score(b))[0]?.href??new URL('/favicon.ico',location.href).href;})()"#;
    let result=call("Runtime.evaluate",json!({"expression":expression,"contextId":world["executionContextId"],"returnByValue":true})).await.ok()?;
    let url = result["result"]["value"].as_str()?;
    if let Some((_, encoded)) = url
        .strip_prefix("data:")
        .and_then(|url| url.split_once(";base64,"))
    {
        return (encoded.len() <= 183500).then(|| encoded.to_owned());
    }
    let url = url::Url::parse(url)
        .ok()
        .or_else(|| url::Url::parse(address).ok()?.join(url).ok())?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let fetched=call("Network.loadNetworkResource",json!({"frameId":frame,"url":url.as_str(),"options":{"disableCache":false,"includeCredentials":false}})).await.ok()?;
    let handle = fetched["resource"]["stream"].as_str()?;
    let mut bytes = Vec::new();
    let icon = async {
        loop {
            let read = call("IO.read", json!({"handle":handle,"size":65536}))
                .await
                .ok()?;
            let data = read["data"].as_str().unwrap_or_default();
            if read["base64Encoded"] == true {
                bytes.extend(STANDARD.decode(data).ok()?);
            } else {
                bytes.extend_from_slice(data.as_bytes());
            }
            if bytes.len() > 131072 {
                return None;
            }
            if read["eof"] == true {
                return (!bytes.is_empty()).then(|| STANDARD.encode(&bytes));
            }
        }
    }
    .await;
    let _ = call("IO.close", json!({"handle":handle})).await;
    icon
}
fn append_history(folder: &Path, line: Value) {
    use std::io::Write;
    let path = folder.join("visits.jsonl");
    let prior = fs::metadata(&path).map_or(0, |m| m.len());
    if prior > 4 * 1024 * 1024 {
        return;
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path)
        && writeln!(file, "{line}").is_ok()
        && prior <= 256 * 1024
        && file.metadata().is_ok_and(|m| m.len() > 256 * 1024)
    {
        let folder = folder.to_owned();
        tokio::task::spawn_blocking(move || {
            let _ = super::history::fold_journal(&folder);
        });
    }
}

fn download_params(name: &str, session: Option<&str>) -> Value {
    let mut params = json!({"name":name});
    if let Some(session) = session {
        params["session"] = json!(session);
    }
    params
}
async fn finish_download(
    live: &Living,
    guid: &str,
    name: &str,
    session: Option<&str>,
    received: Option<f64>,
) -> Option<PathBuf> {
    let home = &live.home;
    let name = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.trim_start_matches('.'))
        .filter(|name| !name.is_empty())
        .unwrap_or("download");
    let folder = downloads::folder(home).ok()?;
    let staging = downloads::staging(home).ok()?;
    let source = staging.join(guid);
    let completion = downloads::completed(&staging, guid, received)?;
    let rights = match session {
        Some(id) => Some(Access::for_session(home, &live.engine, &live.secret_places, Some(id), &live.pipe.stopping()).await),
        None => None,
    };
    files::seal_file(&source).ok()?;
    let mut candidates = downloads::candidates(&folder, name).ok()?;
    let target = loop {
        let target = candidates.next()?;
        if target.try_exists().ok()? { continue; }
        let allowed = match &rights {
            None => Ok(()),
            Some(Err(why)) => Err(why.clone()),
            Some(Ok(access)) => access.resources.files("edit", std::slice::from_ref(&target)).await,
        };
        if let Err(why) = allowed {
            if live.pipe.stopping().is_cancelled() { return None; }
            if let Err(error) = completion.refused(&staging, guid).and_then(|()| downloads::forget(&staging, guid)) {
                eprintln!("Couldn't clear a refused browser download: {error}");
            }
            if let Some(id) = session {
                live.tabs.lock().await.download_notes.entry(id.into()).or_default().push(why);
            }
            return None;
        }
        match downloads::place(&source, &target) {
            Ok(true) => break target,
            Ok(false) => continue,
            Err(error) => {
                eprintln!("Couldn't keep a completed browser download: {error}");
                return None;
            }
        }
    };
    if let Err(error) = files::sync_parent(&target)
        .and_then(|()| completion.record(home, &target))
    {
        eprintln!("Couldn't verify a completed browser download: {error}");
    }
    if session.is_some() { let _ = downloads::forget(&staging, guid); }
    Some(target)
}
struct Lease {
    live: Arc<Living>,
    release: mpsc::UnboundedSender<Command>,
    generation: u64,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.release.send(Command::Release(self.generation));
    }
}
enum Command {
    Acquire(oneshot::Sender<io::Result<Lease>>),
    Existing(oneshot::Sender<Option<Lease>>),
    Release(u64),
}
#[derive(Clone)]
pub struct Browser {
    unprotected: tokio::sync::watch::Sender<Option<UnprotectedBrowser>>,
    installer: Installer,
    home: PathBuf,
    commands: mpsc::UnboundedSender<Command>,
    asks: BrowserAsks,
    events: broadcast::Sender<Value>,
    vault: Arc<Mutex<std::sync::Weak<crate::vault::Resident>>>,
}
pub struct BrowserTask {
    browser: Browser,
    stop: CancellationToken,
    task: Option<JoinHandle<()>>,
}
impl BrowserTask {
    pub(super) fn start(home: PathBuf, engine: Engine, installer: Installer, asks: BrowserAsks) -> io::Result<Self> {
        let config: Config =
            serde_json::from_str(include_str!("../../../../resources/browser/config.json"))
                .map_err(io::Error::other)?;
        let (commands, inbox) = mpsc::unbounded_channel();
        let events = asks.events();
        let stop = CancellationToken::new();
        let browser = Browser {
            unprotected: tokio::sync::watch::channel(None).0,
            installer: installer.clone(),
            home: home.clone(),
            commands,
            asks,
            events,
            vault: Arc::new(Mutex::new(std::sync::Weak::new())),
        };
        let task = tokio::spawn(manager(
            home,
            Arc::new(config),
            engine,
            installer,
            browser.clone(),
            inbox,
            stop.clone(),
        ));
        Ok(Self {
            browser,
            stop,
            task: Some(task),
        })
    }
    pub fn browser(&self) -> Browser {
        self.browser.clone()
    }
    pub async fn stop(mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}
impl Drop for BrowserTask {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
impl Browser {
    pub fn attach_vault(&self, vault: &Arc<crate::vault::Resident>) {
        if let Ok(mut attached) = self.vault.lock() {
            *attached = Arc::downgrade(vault);
        }
    }
    pub fn unprotected(&self) -> tokio::sync::watch::Receiver<Option<UnprotectedBrowser>> {
        self.unprotected.subscribe()
    }
    pub fn events(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }
    pub fn asks(&self) -> BrowserAsks {
        self.asks.clone()
    }
    async fn existing(&self) -> Option<Lease> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(Command::Existing(reply)).ok()?;
        answer.await.ok().flatten()
    }
    async fn existing_panel(&self, panel: &str) -> io::Result<Option<Lease>> {
        if let Some(lease) = self.existing().await {
            return Ok(Some(lease));
        }
        let saved: Vec<Value> = files::text_of(&self.home.join("run/pages.json"))
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if saved
            .iter()
            .any(|page| page["panel"].as_str() == Some(panel))
        {
            return self.acquire().await.map(Some);
        }
        // A different request may have restored the saved tabs in the meantime.
        Ok(self.existing().await)
    }
    async fn acquire(&self) -> io::Result<Lease> {
        self.acquire_with_progress(None).await
    }
    async fn acquire_with_progress(
        &self,
        progress: Option<(mpsc::UnboundedSender<Value>, Value)>,
    ) -> io::Result<Lease> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::Acquire(reply))
            .map_err(|_| io::Error::other("The browser is closed."))?;
        if !self.installer.installed()
            && let Some((sender, token)) = progress
        {
            let _ = sender.send(json!({"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":token,"progress":0,"message":"Getting the browser ready…"}}));
        }
        answer
            .await
            .map_err(|_| io::Error::other("The browser is closed."))?
    }
}
const PREVIEW_NO_WEBRTC: &str = r#"(() => {
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel"]) {
    try {
      Object.defineProperty(window, name, { value: undefined, writable: false, configurable: false });
    } catch (_) {}
  }
})();"#;

/// Whether a preview page may load `file`: only files in its own folder and below (links followed).
fn preview_allows(folder: &Path, file: &Path) -> bool {
    kuvo_store::secret_places::real_path(file).is_some_and(|real| real.starts_with(folder))
}

/// Whether a preview request's address is malformed: unparseable, or a `file:` address without a
/// path.
fn preview_request_malformed(parsed: Option<&url::Url>) -> bool {
    match parsed {
        None => true,
        Some(url) => url.scheme() == "file" && url.path().is_empty(),
    }
}

/// Whether a preview page may ask for an address of this kind at all: only what stays on this
/// computer (its own files, and what the page makes itself). Anything else, the web or a kind
/// Chrome adds later, is refused here rather than left to the proxy beneath.
fn preview_scheme_allowed(url: &url::Url) -> bool {
    matches!(url.scheme(), "file" | "data" | "blob" | "about")
}

/// The real file and its folder for a local HTML preview: a regular `.html` or `.htm` file on this
/// computer, never a network path or anything else.
fn preview_target_folder(path: &str) -> io::Result<(PathBuf, PathBuf)> {
    let refuse = |message: &str| io::Error::other(message.to_owned());
    kuvo_os::given_path::check(Path::new(path), None)?;
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(refuse("Only a local file can be opened as a page."));
    }
    let real = path
        .canonicalize()
        .map_err(|_| refuse("That file isn’t there anymore."))?;
    if !real.is_file() {
        return Err(refuse("Only a regular file can be opened as a page."));
    }
    let name = real
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let html = name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && (extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm"))
    });
    if !html {
        return Err(refuse("Only an HTML file can be opened as a page."));
    }
    let folder = real
        .parent()
        .ok_or_else(|| refuse("That file has no folder."))?
        .to_path_buf();
    Ok((real, folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_opens_only_a_regular_local_html_file() {
        let folder = tempfile::tempdir().unwrap();
        let html = folder.path().join("index.html");
        fs::write(&html, "<title>Page</title>").unwrap();
        let (file, scope) = preview_target_folder(html.to_str().unwrap()).unwrap();
        assert_eq!(file, html.canonicalize().unwrap());
        assert_eq!(scope, folder.path().canonicalize().unwrap());
        assert!(preview_target_folder(folder.path().to_str().unwrap()).is_err());
        let text = folder.path().join("notes.txt");
        fs::write(&text, "notes").unwrap();
        assert!(preview_target_folder(text.to_str().unwrap()).is_err());
        for network in [r"\\server\share\page.html", r"//server/share/page.html", r"/\server\share\page.html", r"\/server/share/page.html"] {
            assert!(preview_target_folder(network).is_err(), "{network}");
        }
        let photo = folder.path().join("photo.png");
        fs::write(&photo, "png").unwrap();
        assert!(preview_allows(&scope, &photo));
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        assert!(!preview_allows(&scope, &outside));
    }

    #[test]
    fn a_preview_refuses_an_unparseable_address_or_a_file_address_without_a_path() {
        assert!(preview_request_malformed(None));
        let valid = url::Url::parse("file:///work/index.html").unwrap();
        assert!(!preview_request_malformed(Some(&valid)));
        let web = url::Url::parse("https://example.com/").unwrap();
        assert!(!preview_request_malformed(Some(&web)));
    }

    #[test]
    fn a_preview_asks_only_for_what_stays_on_this_computer() {
        for allowed in ["file:///work/photo.png", "data:text/plain,hi", "blob:file:///0b1c", "about:blank"] {
            assert!(preview_scheme_allowed(&url::Url::parse(allowed).unwrap()), "{allowed}");
        }
        for refused in ["https://example.com/", "http://127.0.0.1:9/", "wss://example.com/", "ftp://example.com/a", "chrome-extension://abc/page.html", "filesystem:https://example.com/temporary/a"] {
            assert!(!preview_scheme_allowed(&url::Url::parse(refused).unwrap()), "{refused}");
        }
    }
}

async fn manager(
    home: PathBuf,
    config: Arc<Config>,
    engine: Engine,
    installer: Installer,
    browser: Browser,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    stop: CancellationToken,
) {
    let idle = std::env::var("KUVO_BROWSER_IDLE")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(600));
    let tab_idle = std::env::var("KUVO_BROWSER_TAB_IDLE")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(3600))
        .max(Duration::from_secs(1));
    let tab_interval = (tab_idle / 2).min(Duration::from_secs(300));
    let mut tidy_at = Instant::now() + tab_interval;
    let mut expiry = tokio::time::interval(Duration::from_secs(3600));
    let mut current: Option<Arc<Living>> = None;
    let mut generation = 0u64;
    let mut users = 0usize;
    let mut deadline: Option<Instant> = None;
    loop {
        // Only a running, accepted build counts, never a trial or a failed start.
        let warning = current.as_ref().filter(|live| live.pipe.running()).and_then(|live| live.pipe.unprotected);
        if *browser.unprotected.borrow() != warning {
            browser.unprotected.send_replace(warning);
        }
        let stopping = current.as_ref().filter(|_| warning.is_some()).map(|live| live.pipe.stopping());
        tokio::select! {
            () = async { if let Some(stop) = stopping { stop.cancelled().await } else { std::future::pending().await } } => {},
            ()=stop.cancelled()=>break,
            _=expiry.tick()=>{
                let home=home.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(error)=downloads::recovery::expire(&home,kuvo_store::now_ms()){
                        eprintln!("Could not check deleted downloads: {error}");
                    }
                });
            },
            command=inbox.recv()=>match command {
                Some(Command::Acquire(reply))=>{
                    if reply.is_closed(){continue;}
                    if current.as_ref().is_some_and(|live|!live.pipe.running())&& let Some(old)=current.take(){old.stop().await;}
                    if current.is_none(){
                        let prepared=tokio::select!{()=stop.cancelled()=>break,result=installer.ensure()=>result};
                        if let Err(error)=prepared{let _=reply.send(Err(error));continue;}
                        if reply.is_closed(){continue;}
                        // Once launch starts, finish its trial/rollback before
                        // shutdown can release the lock and the saved profile.
                        let launched=Living::launch(home.clone(),config.clone(),engine.clone(),&installer,browser.asks.clone(),browser.events.clone()).await;
                        match launched{Ok(live)=>{current=Some(live);generation+=1;users=0;tidy_at=Instant::now()+tab_interval;},Err(error)=>{let _=reply.send(Err(error));continue;}}
                    }
                    users+=1;deadline=None;
                    let lease=Lease{live:current.as_ref().expect("launched browser").clone(),release:browser.commands.clone(),generation};let _=reply.send(Ok(lease));
                },
                Some(Command::Existing(reply))=>{
                    let lease=current.as_ref().filter(|live|live.pipe.running()).map(|live|{users+=1;deadline=None;Lease{live:live.clone(),release:browser.commands.clone(),generation}});let _=reply.send(lease);
                },
                Some(Command::Release(of)) if of==generation=>{
                    users=users.saturating_sub(1);
                    if users==0 {
                        if installer.has_trial() && let Some(live)=current.as_ref() && !live.busy().await && let Some(live)=current.take() {
                            live.stop().await;
                            deadline=None;
                        } else {deadline=Some(Instant::now()+idle);}
                    }
                },
                Some(Command::Release(_))=>{},None=>break,
            },
            ()=installer.staged(),if current.is_some() && users==0=>{
                if installer.has_trial() && let Some(live)=current.as_ref() && !live.busy().await && let Some(live)=current.take(){
                    live.stop().await;
                    deadline=None;
                }
            },
            ()=tokio::time::sleep_until(tidy_at),if current.is_some()=>{
                if let Some(live)=current.as_ref(){live.tidy_tabs(tab_idle).await;}
                tidy_at=Instant::now()+tab_interval;
            },
            ()=async{match deadline{Some(at)=>tokio::time::sleep_until(at).await,None=>std::future::pending().await}}=>{
                if let Some(live)=current.as_ref() && live.busy().await {
                    deadline=Some(Instant::now()+idle);
                } else {
                    if let Some(live)=current.take(){live.stop().await;}
                    deadline=None;
                }
            },
        }
    }
    if let Some(live) = current {
        live.stop().await;
    }
}
