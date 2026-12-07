//! The resident's app registration and its public version announcement. A Mac's app registers where it
//! is and updates itself; on Windows and Linux the box updates the installed app (`kuvo_app_update`), which
//! says here that it's open.

use std::{
    io,
    sync::{Arc, Weak},
};

use http::StatusCode;
use kuvo_app_update::Updates;
use kuvo_keeper::{fleet, update_status, updater};
use kuvo_peers::setup_lists::{LocalVersions, ResidentPeers};
use kuvo_protocol::routes::{
    get_kuvo_box_app as get, post_kuvo_box_app as post, post_kuvo_box_app_open as open,
    types::{GetKuvoBoxAppStatus200 as Status, GetKuvoBoxAppStatus200Update as Update, GetKuvoBoxAppStatus200UpdateWaiting as Waiting},
};
use kuvo_server::{Access, Caller, LocalOrigin, Refusal, Registry, RouteReply, Transport};
use kuvo_services::{config, mac_app};
use kuvo_store::{home::Home, release_version};
use serde_json::Value;
use tokio::sync::Mutex;

struct App {
    home: Home,
    is_mac: bool,
    own_mac: bool,
    /// The app installed here, where this box updates it.
    updates: Option<Arc<Updates>>,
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
        let app_check = if self.is_mac {
            selected
                .as_deref()
                .and_then(|version| mac_app::app_check(&self.home.run(), version))
        } else {
            // (The app that's open is older than the one that opens: it restarts by this.)
            self.updates.as_ref().and_then(|updates| Some(updates.view().borrow().waiting.as_ref()?.version.clone()))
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
    async fn installed(&self) -> Option<&Arc<Updates>> {
        let updates = self.updates.as_ref()?;
        updates.now().await.installed.map(|_| updates)
    }

    /// How this computer's app stands, as it's answered.
    async fn status(&self) -> Status {
        let mut status = mac_app::status(&self.home.run(), now());
        let view = match &self.updates {
            Some(updates) => Some(updates.now().await),
            None => None,
        };
        status.update = view.and_then(|view| {
            Some(Update {
                installed: view.installed?,
                waiting: view.waiting.map(|waiting| Waiting { version: waiting.version, since: waiting.since.into() }),
                said: view.said,
                checked: update_status::checked(&self.home).map(Into::into),
                busy: view.preparing || updater::busy(&self.home),
            })
        });
        status
    }

    /// The installed app says it's open, its window drawn: its version and its process.
    async fn opened(&self, updates: &Updates, call: &kuvo_server::DispatchRequest) -> Result<(), Refusal> {
        if !matches!(call.caller, Caller::Local(Transport::Http { origin: LocalOrigin::App, .. })) {
            return Err(Refusal::new(StatusCode::FORBIDDEN, "Only Kuvo’s app on this computer says that it’s open."));
        }
        let given: Value = serde_json::from_slice(&call.body).unwrap_or_default();
        let version = given["version"].as_str().filter(|version| release_version::valid(version));
        let (Some(version), Some(process)) = (version, given["process"].as_u64().and_then(|id| u32::try_from(id).ok())) else {
            return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say the app’s version and its process."));
        };
        if updates.opened(version.to_owned(), process).await { Ok(()) } else { Err(Refusal::new(StatusCode::CONFLICT, "That isn’t the app that’s installed here.")) }
    }
}

fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

use kuvo_store::now_ms as now;

/// Begins updating the app installed on this computer, where it has one the box updates.
pub fn updates(home: &Home) -> Option<Arc<Updates>> {
    let lacks = |program: &std::path::Path| -> io::Result<Option<String>> {
        #[cfg(target_os = "linux")]
        return Ok(crate::linux_system::lacks(program)?.map(|lacks| crate::linux_system::lacks_line(&lacks, crate::linux_system::Packages::here())));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = program;
            Ok(None)
        }
    };
    match Updates::start(home, Arc::new(lacks)) {
        Ok(updates) => updates.map(Arc::new),
        Err(error) => {
            eprintln!("Kuvo’s app isn’t updated from here: {error}");
            None
        }
    }
}

pub async fn register(
    routes: &mut Registry,
    home: Home,
    is_mac: bool,
    peers: Arc<ResidentPeers>,
    updates: Option<Arc<Updates>>,
) -> io::Result<()> {
    let app = Arc::new(App {
        own_mac: config::is_own_home_mac(home.root(), is_mac),
        home,
        is_mac,
        updates,
        peers: Arc::downgrade(&peers),
        writer: Mutex::new(()),
        opening: Mutex::new(()),
    });
    app.publish().await?;
    if let Some(updates) = &app.updates {
        // (What's announced follows what opens, for as long as the box runs.)
        let (mut view, follows) = (updates.view(), Arc::downgrade(&app));
        tokio::spawn(async move {
            while view.changed().await.is_ok() {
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
    let registration = app.clone();
    routes.register::<post::Spec, _, _>(Access::Any, move |call| {
        let app = registration.clone();
        async move {
            if let Some(updates) = app.installed().await {
                app.opened(updates, &call.request).await?;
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
                    "Only Kuvo Code on this Mac opens its app.",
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
