//! The resident's app registration and its public version announcement. A Mac's app registers where it
//! is. Its computer's updater updates it (`kuvo_keeper::app`), as on Windows and Linux, and what it says of
//! it is only passed on here; an app that still updates with Sparkle does that itself.

use std::{
    io,
    sync::{Arc, Weak},
};

use futures_core::Stream;
use futures_util::StreamExt as _;
use http::StatusCode;
use kuvo_keeper::{app::{self, View}, fleet, update_status, updater};
use kuvo_peers::setup_lists::{LocalVersions, ResidentPeers};
use kuvo_protocol::routes::{
    get_kuvo_box_app as get, get_kuvo_box_app_events as events, post_kuvo_box_app as post, post_kuvo_box_app_open as open,
    types::{GetKuvoBoxAppStatus200 as Status, GetKuvoBoxAppStatus200Update as Update, GetKuvoBoxAppStatus200UpdateBack as Back, GetKuvoBoxAppStatus200UpdateWaiting as Waiting},
};
use kuvo_server::{Access, Caller, JsonLine, LocalOrigin, Refusal, Registry, RouteReply, Transport};
use kuvo_services::{config, mac_app};
use kuvo_store::{home::Home, release_version};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

struct App {
    home: Home,
    is_mac: bool,
    own_mac: bool,
    peers: Weak<ResidentPeers>,
    writer: Mutex<()>,
    opening: Mutex<()>,
}

impl App {
    async fn publish(&self) -> io::Result<()> {
        let selected = update_status::version(&self.home).ok().flatten();
        let running = fleet::installed(&self.home)
            .ok()
            .and_then(|(version, _)| version)
            .filter(|version| release_version::order(version).is_some());
        let version = if self.is_mac {
            mac_app::legacy_version(self.home.root())
        } else {
            selected.clone()
        };
        // (The app that's open is older than the one that opens: it restarts by this. A Mac's app that
        // updates with Sparkle still looks for its update as Kuvo here is newer.)
        let waiting = app::view(&self.home).and_then(|view| Some(view.waiting?.version));
        let app_check = if self.is_mac && waiting.is_none() {
            selected
                .as_deref()
                .and_then(|version| mac_app::app_check(&self.home.run(), version))
        } else {
            waiting
        };
        let peers = self.peers.upgrade().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "The computer list is not running.",
            )
        })?;
        peers
            .announce_versions(LocalVersions {
                version,
                running,
                app_check,
                is_mac: self.is_mac,
            })
            .await
    }

    fn own_home(&self) -> Result<(), Refusal> {
        if self.own_mac {
            Ok(())
        } else {
            Err(Refusal::new(StatusCode::CONFLICT, mac_app::ONLY_MAC))
        }
    }

    /// This computer's installed app, where it has one: elsewhere only a Mac's registers here.
    async fn installed(&self) -> Option<View> {
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || app::view(&home)).await.ok().flatten()
    }

    /// How this computer's app stands, as it's answered.
    async fn status(&self) -> Status {
        let mut status = mac_app::status(&self.home.run(), now());
        status.update = self.installed().await.and_then(|view| {
            // (One that ended while it made a version ready can't have said that it stopped.)
            let preparing = view.preparing && updater::owns_updates(&self.home);
            Some(Update {
                installed: view.installed?,
                waiting: view.waiting.map(|waiting| Waiting { version: waiting.version, since: waiting.since.into() }),
                said: view.said,
                held: view.held,
                back: view.back.map(|back| Back { words: back.words(), version: back.from }),
                // The keeper records the check before it clears its busy marker.
                busy: preparing || updater::busy(&self.home),
                preparing: Some(preparing),
                checked: update_status::checked(&self.home).map(Into::into),
            })
        });
        status
    }

    /// How this computer's app stands, now and as that changes: read again only as the updater, or the
    /// app, writes something of it.
    fn follow(self: Arc<Self>, cancel: CancellationToken) -> impl Stream<Item = Status> + Send + 'static {
        async_stream::stream! {
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            files.set_files(app::says_in(&self.home).into_iter().chain(updater::busy_in(&self.home)).collect());
            let mut said = None;
            loop {
                let status = self.status().await;
                let now = serde_json::to_value(&status.update).ok();
                if said.as_ref() != Some(&now) {
                    said = Some(now);
                    yield status;
                }
                tokio::select! {
                    () = files.changed() => {}
                    () = cancel.cancelled() => break,
                }
            }
        }
    }

    /// COMPAT(2027-03-11): An app from before it said so to the updater itself says that it's open: its version and process.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    async fn opened(&self, call: &kuvo_server::DispatchRequest) -> Result<(), Refusal> {
        if !matches!(call.caller, Caller::Local(Transport::Http { origin: LocalOrigin::App, .. })) {
            return Err(Refusal::new(StatusCode::FORBIDDEN, "Only Kuvo’s app on this computer says that it’s open."));
        }
        let given: Value = serde_json::from_slice(&call.body).unwrap_or_default();
        let version = given["version"].as_str().filter(|version| release_version::valid(version));
        let (Some(version), Some(process)) = (version, given["process"].as_u64().and_then(|id| u32::try_from(id).ok())) else {
            return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say the app’s version and its process."));
        };
        let (home, version) = (self.home.clone(), version.to_owned());
        let ours = tokio::task::spawn_blocking(move || app::opened(&home, &version, process)).await.map_err(internal)?.map_err(internal)?;
        if ours { Ok(()) } else { Err(Refusal::new(StatusCode::CONFLICT, "That isn’t the app that’s installed here.")) }
    }
}

fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

use kuvo_store::now_ms as now;

pub async fn register(
    routes: &mut Registry,
    home: Home,
    is_mac: bool,
    peers: Arc<ResidentPeers>,
) -> io::Result<()> {
    let app = Arc::new(App {
        own_mac: config::is_own_home_mac(home.root(), is_mac),
        home,
        is_mac,
        peers: Arc::downgrade(&peers),
        writer: Mutex::new(()),
        opening: Mutex::new(()),
    });
    app.publish().await?;
    {
        // (What's announced follows what the updater says, for as long as the box runs.)
        let follows = Arc::downgrade(&app);
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(app::says_in(&app.home));
        tokio::spawn(async move {
            loop {
                files.changed().await;
                let Some(app) = follows.upgrade() else { return };
                let _writer = app.writer.lock().await;
                if let Err(error) = app.publish().await {
                    eprintln!("Saying which version of Kuvo’s app opens: {error}");
                }
            }
        });
    }
    let read = app.clone();
    routes.register::<get::Spec, _, _>(Access::Any, move |_| {
        let app = read.clone();
        async move {
            if app.installed().await.is_none() {
                app.own_home()?;
            }
            Ok(RouteReply::json::<200>(app.status().await))
        }
    });
    let follows = app.clone();
    routes.register::<events::Spec, _, _>(Access::LocalApp, move |call| {
        let app = follows.clone();
        async move {
            if app.installed().await.is_none() {
                app.own_home()?;
            }
            Ok(RouteReply::ndjson::<200>(app.follow(call.cancel).map(JsonLine::new)))
        }
    });
    let registration = app.clone();
    routes.register::<post::Spec, _, _>(Access::Any, move |call| {
        let app = registration.clone();
        async move {
            // (A Mac's app registers where it is all the same: it says that it's open to the updater itself.)
            if !app.is_mac && app.installed().await.is_some() {
                app.opened(&call.request).await?;
                return Ok(RouteReply::json::<200>(app.status().await));
            }
            app.own_home()?;
            let origin = match call.request.caller {
                Caller::Local(Transport::Http { origin, .. }) => origin,
                Caller::Local(Transport::Ssh { .. }) => LocalOrigin::Mac,
                _ => LocalOrigin::Direct,
            };
            let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
            // Once a registration begins, its durable record and its local
            // publication settle together even if the caller disconnects.
            tokio::spawn(async move {
                let _writer = app.writer.lock().await;
                let run = app.home.run();
                tokio::task::spawn_blocking(move || mac_app::register(&run, &given, origin, now()))
                    .await
                    .map_err(internal)??;
                app.publish().await.map_err(internal)?;
                Ok(RouteReply::json::<200>(mac_app::status(
                    &app.home.run(),
                    now(),
                )))
            })
            .await
            .map_err(internal)?
        }
    });
    routes.register::<open::Spec, _, _>(Access::Local, move |call| {
        let app = app.clone();
        async move {
            app.own_home()?;
            if !matches!(
                call.request.caller,
                Caller::Local(
                    Transport::Http {
                        origin: LocalOrigin::App | LocalOrigin::Mac,
                        ..
                    } | Transport::Http { internal: true, .. }
                        | Transport::Ssh { .. }
                )
            ) {
                return Err(Refusal::new(
                    StatusCode::FORBIDDEN,
                    "Only this Mac can open its Kuvo app.",
                ));
            }
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
            if let Some(token) = body["gone"].as_str() {
                mac_app::forget_tools(&app.home.run(), token, now()).map_err(internal)?;
            }
            tokio::spawn(async move {
                let _opening = app.opening.lock().await;
                mac_app::open_browser(app.home.root())
                    .await
                    .map_err(|message| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, message))?;
                Ok(RouteReply::json::<200>(mac_app::status(
                    &app.home.run(),
                    now(),
                )))
            })
            .await
            .map_err(internal)?
        }
    });
    Ok(())
}
