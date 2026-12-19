//! One preference per resident. Changes are published only after the replacement
//! reaches disk. This stream stays attached when the activity feed isn't running.
use kuvo_protocol::routes::{
    get_kuvo_box_tray as get, get_kuvo_box_tray_events as events, put_kuvo_box_tray as put,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    enabled: bool,
}

fn read(path: &Path) -> io::Result<bool> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    let saved: Saved = serde_json::from_slice(&bytes)?;
    if saved.version != 1 {
        return Err(io::Error::other("Update Kuvo to read this setting."));
    }
    Ok(saved.enabled)
}

fn unavailable(e: io::Error) -> Refusal {
    Refusal::new(
        http::StatusCode::SERVICE_UNAVAILABLE,
        format!("Can’t access the icon setting. {e}"),
    )
}

pub(super) struct Visibility {
    pub enabled: watch::Receiver<bool>,
    pub available: watch::Sender<Option<bool>>,
}

pub(super) fn register(routes: &mut Registry, home: &Path) -> Visibility {
    let path = home.join("run/tray.json");
    let (publish, enabled) = watch::channel(read(&path).unwrap_or(false));
    let (available, host) = watch::channel(None);
    let writes = Mutex::new(());
    let setting = Arc::new(move |change: Option<bool>| -> Result<bool, Refusal> {
        let _guard = writes.lock().unwrap_or_else(|e| e.into_inner());
        let current = read(&path).map_err(unavailable)?;
        let value = change.unwrap_or(current);
        if current != value {
            let bytes = serde_json::to_vec(&Saved {
                version: 1,
                enabled: value,
            })
            .map_err(|e| unavailable(e.into()))?;
            kuvo_store::files::write_atomic(&path, &bytes).map_err(unavailable)?;
        }
        publish.send_if_modified(|shown| std::mem::replace(shown, value) != value);
        Ok(value)
    });
    let (show, status) = (setting.clone(), host.clone());
    routes.register::<get::Spec, _, _>(Access::LocalApp, move |_| {
        let result = show(None).map(|enabled| {
            RouteReply::json::<200>(get::Status200 {
                enabled,
                available: *status.borrow(),
            })
        });
        std::future::ready(result)
    });
    let (save, status) = (setting.clone(), host.clone());
    routes.register::<put::Spec, _, _>(Access::LocalApp, move |call| {
        let result = save(Some(call.body.enabled)).map(|enabled| {
            RouteReply::json::<200>(put::Status200 {
                enabled,
                available: *status.borrow(),
            })
        });
        std::future::ready(result)
    });
    let changes = enabled.clone();
    let keep = available.clone();
    routes.register::<events::Spec, _, _>(Access::LocalApp, move |call| {
        let (mut changes, mut host) = (changes.clone(), keep.subscribe());
        let ready = setting(None);
        async move {
            ready?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                loop {
                    let enabled = *changes.borrow_and_update();
                    let available = *host.borrow_and_update();
                    yield JsonLine::new(events::Status200 {enabled,available})?;
                    tokio::select! {
                        result = changes.changed() => if result.is_err() { break; },
                        result = host.changed() => if result.is_err() { break; },
                        () = call.cancel.cancelled() => break,
                    }
                }
            }))
        }
    });
    Visibility { enabled, available }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{Method, StatusCode};
    use http_body_util::BodyExt;
    use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Transport};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    fn resident(home: &Path) -> Dispatcher {
        let mut registry = Registry::new();
        let _host = register(&mut registry, home);
        registry.build(LineTiming::default())
    }

    fn request(change: Option<bool>) -> DispatchRequest {
        DispatchRequest {
            method: if change.is_some() {
                Method::PUT
            } else {
                Method::GET
            },
            path: "kuvo/box/tray".into(),
            headers: Default::default(),
            body: change
                .map(|enabled| json!({"enabled":enabled}).to_string().into())
                .unwrap_or_default(),
            caller: Caller::Local(Transport::Http {
                origin: LocalOrigin::App,
                internal: false,
            }),
        }
    }

    async fn read(resident: &Dispatcher, change: Option<bool>) -> Value {
        let answer = resident
            .dispatch(request(change), CancellationToken::new())
            .await;
        assert_eq!(answer.status, StatusCode::OK);
        serde_json::from_slice(&answer.body.collect().await.unwrap().to_bytes()).unwrap()
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs Explorer on a signed-in desktop"]
    async fn the_settings_route_removes_and_restores_the_resident_icon() {
        use crate::box_at_work::{Menu, tray};
        use kuvo_peers::{
            directory::Roster,
            setup_lists::{ResidentPeers, system_clock},
        };
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        std::fs::create_dir(home.join("run")).unwrap();
        let mut registry = Registry::new();
        let engine = kuvo_engine::Engine::new(home.to_owned(), Default::default()).unwrap();
        let sessions = engine.register(&mut registry);
        let peers = ResidentPeers::start(
            home,
            Roster {
                here: None,
                main: None,
                name: "Tray test".into(),
                members: vec![],
            },
            None,
            None,
            Arc::new(system_clock),
        )
        .await
        .unwrap();
        let menu = Arc::new(Menu {
            home: home.to_owned(),
            applies: false,
            is_mac: false,
            engine,
            peers: peers.reader(),
            limits: Default::default(),
            followed: Default::default(),
        });
        let visibility = register(&mut registry, home);
        let mut icon = visibility.available.subscribe();
        let task = tray::attach(home.join("no-launcher.exe"), visibility, menu, sessions);
        let here = registry.build(LineTiming::default());
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            for enabled in [true, false, true, false] {
                if enabled != read(&here, None).await["enabled"] {
                    assert_eq!(read(&here, Some(enabled)).await["enabled"], enabled);
                }
                icon.wait_for(|shown| *shown == enabled.then_some(true))
                    .await
                    .unwrap();
                println!(
                    "Settings enabled = {enabled}, Explorer registration = {:?}",
                    *icon.borrow()
                );
            }
        })
        .await
        .unwrap();
        task.abort();
    }

    #[tokio::test]
    async fn hiding_is_local_survives_restart_and_listeners_can_show_it_again() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("run")).unwrap();
        let here = resident(home.path());
        let mut stream = request(None);
        stream.path.push_str("/events");
        let mut lines = here.dispatch(stream, CancellationToken::new()).await.body;
        for enabled in [true, false, true] {
            let line = lines.frame().await.unwrap().unwrap().into_data().unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&line).unwrap(),
                json!({"enabled":enabled})
            );
            if !enabled {
                assert_eq!(
                    read(&resident(home.path()), None).await,
                    json!({"enabled":false})
                );
                assert_eq!(
                    read(&resident(other.path()), None).await,
                    json!({"enabled":true})
                );
            }
            assert_eq!(
                read(&here, Some(!enabled)).await,
                json!({"enabled":!enabled})
            );
        }
        let mut remote = request(Some(true));
        remote.caller = Caller::Local(Transport::Ssh { internal: false });
        assert_eq!(
            here.dispatch(remote, CancellationToken::new()).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(read(&here, None).await, json!({"enabled":false}));
    }
}
