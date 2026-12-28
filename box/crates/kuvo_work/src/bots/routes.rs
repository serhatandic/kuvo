//! `kuvo/bots` and its events: this box's bots, each with what it's doing now.

mod page;

use kuvo_protocol::{bot_words, display_words::{Direction, TimestampUnit}};
use kuvo_os::timer_fires::{self, Timer};
use std::{sync::Arc, time::Duration};
use kuvo_services::marketplace::routes::MarketplaceService;

use http::StatusCode;
use kuvo_protocol::routes::{
    delete_kuvo_bots_id as delete, get_kuvo_bots as list, get_kuvo_bots_events as events,
    get_kuvo_bots_templates as templates, patch_kuvo_bots_id as change, post_kuvo_bots as make,
    post_kuvo_bots_id_arrived as arrived, post_kuvo_bots_id_seen as seen,
    post_kuvo_bots_retell as retell,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde_json::Value;

use super::{Bots, held};

/// A run's end and what follows it a moment after are one change.
const SETTLES: Duration = Duration::from_millis(250);

async fn said(bots: &Bots) -> Result<(Value, Option<i64>), Refusal> {
    let read = bots.clone();
    let (mut value, next) = tokio::task::spawn_blocking(move || {
        let bots = read;
        let (mut value, mut next) = bots.said();
        let at = kuvo_store::now_ms();
        let now = at as f64;
        let mut still = bots.inner.still.lock().expect("bots' words");
        still.keep_only(rows_of(&value, "bots").chain(rows_of(&value, "elsewhere")));
        for key in ["bots", "elsewhere"] {
            for row in value.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                let due = kuvo_protocol::display_words::time_fields(row, "wakes", TimestampUnit::Seconds, now, Direction::Future);
                // Paused wake-ups stay paused, and do not need a timer for their badge.
                if row["paused"] != true {
                    next = next.into_iter().chain(due).min();
                }
                word_wake_chip(row);
                next = next.into_iter().chain(still.settle(row, at)).min();
                next = next.into_iter().chain(bot_words::word(row, key == "elsewhere", now)).min();
                if key == "elsewhere" {
                    next = next.into_iter().chain(kuvo_protocol::display_words::time_fields(row, "lastSeen", TimestampUnit::Milliseconds, now, Direction::Past)).min();
                }
            }
        }
        drop(still);
        (value, next)
    })
        .await
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if let Some(rows) = value["bots"].as_array_mut() {
        bots.word_models(rows);
    }
    Ok((value, next))
}

fn rows_of<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

/// The chip in a bot's conversation is said by the same reading as its schedule.
fn word_wake_chip(row: &mut Value) {
    let due = row["wakesWords"].as_str();
    let watching = row["watching"].as_u64().is_some_and(|count| count > 0);
    let scheduled = if due.is_none() && !watching {
        // (Said already where they can't be read.)
        row["wakeScheduled"].as_str().map(str::to_owned)
    } else if row["paused"] == true {
        Some("Wake-ups paused".to_owned())
    } else {
        Some(match due {
            Some("due now") => "Wake-up due".into(),
            Some(words) => format!("Wakes {words}"),
            None => "Watches".into(),
        })
    };
    let chip = if row["now"]["waking"] == true { Some("Waking up…".into()) } else { scheduled.clone() };
    if let Some(scheduled) = scheduled {
        row["wakeScheduled"] = scheduled.into();
    }
    if let Some(chip) = chip {
        row["wakeChip"] = chip.into();
    }
}

/// A refusal in its own words, saying (`reason`) where they're all there is to show for it.
pub(super) fn refused((status, message): (u16, String)) -> Refusal {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    if bot_words::explains(&message) {
        return Refusal::json(status, serde_json::json!({ "message": message, "reason": bot_words::EXPLAINED }));
    }
    Refusal::new(status, message)
}

pub(super) fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value)
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

/// A bot's id from its path, as it was sent.
fn bot_of<T>(call: &kuvo_server::RouteCall<T>) -> Result<String, Refusal> {
    call.param("id")
        .and_then(|id| percent_encoding::percent_decode_str(id).decode_utf8().ok())
        .map(|id| id.into_owned())
        .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, super::BOT_GONE))
}

/// A request's body read as JSON, as TypeScript's `parsed` reads it: none for none or what isn't.
pub(super) fn body_of<T>(call: &kuvo_server::RouteCall<T>) -> Value {
    serde_json::from_slice(&call.request.body).unwrap_or(Value::Null)
}

/// A change or delete for a bot on another of your computers, held here for it: `on` names that
/// computer for one this box hasn't heard of yet, `removed` one it doesn't know now.
async fn hold<T>(
    bots: &Bots,
    id: &str,
    given: held::Given,
    call: &kuvo_server::RouteCall<T>,
) -> Result<(u16, Value), Refusal> {
    let query = call
        .request
        .path
        .split_once('?')
        .map_or("", |(_, query)| query);
    let pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_encoding::percent_decode_str(&value.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned();
            (key.to_owned(), value)
        })
        .collect();
    let on = pairs
        .iter()
        .find(|(key, _)| key == "on")
        .map(|(_, value)| value.as_str());
    let removed = pairs.iter().any(|(key, _)| key == "removed");
    let on = bots.owner_elsewhere(id).or(on.map(str::to_owned));
    bots.hold(id, given, on.as_deref(), removed, &call.request.caller)
        .await
        .map_err(refused)
}

/// The routes of the bots' keys of their own, gone: bots use this computer's integrations now.
fn keys_route(path: &str) -> bool {
    if path == "kuvo/bots/keys/refresh" {
        return true;
    }
    let Some(rest) = path.strip_prefix("kuvo/bots/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    matches!(parts.as_slice(), [id, "keys"] | [id, "keys", _] if !id.is_empty())
        && parts.iter().all(|part| !part.is_empty())
}

fn register_changes(bots: &Bots, routes: &mut Registry, marketplace: Option<Arc<MarketplaceService>>) {
    let here = bots.clone();
    let market = marketplace.clone();
    routes.register::<templates::Spec, _, _>(Access::Any, move |_| {
        let bots = here.clone();
        let market = market.clone();
        async move {
            let market = market.ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Marketplace isn’t ready on this computer yet."))?;
            Ok(RouteReply::json::<200>(typed(bots.templates(&market.catalog).await?)?))
        }
    });
    let here = bots.clone();
    // (No agent makes or deletes a bot by itself, whatever its approval: it proposes that on a
    // card, `bot_propose` and `bot_delete`. It changes one only with `bot_change`, which keeps the
    // Undo. Only the person's own app or paired device comes to these three.)
    routes.register::<make::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        let market = marketplace.clone();
        async move {
            let given = body_of(&call);
            let made = bots.make(given, market.as_deref()).await.map_err(refused)?;
            Ok(RouteReply::json::<201>(typed(made)?))
        }
    });
    let here = bots.clone();
    routes.register::<change::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            let given = body_of(&call);
            if given.get("memory").is_some() {
                if !Access::Desktop.admits(&call.request.caller) {
                    return Err(Refusal::new(StatusCode::FORBIDDEN, "Edit memory on the bot’s page."));
                }
                if bots.lives_elsewhere(&id) {
                    return Err(Refusal::new(StatusCode::CONFLICT, "Open the bot on its current computer to edit memory."));
                }
            } else if bots.lives_elsewhere(&id) {
                // (Held, it couldn't be asked about where the job changed meanwhile.)
                if given.get("jobBase").is_some() {
                    return Err(Refusal::new(StatusCode::CONFLICT, "Open the bot on its current computer to edit its job."));
                }
                let given = held::Given::Change(given);
                let (_, held) = hold(&bots, &id, given, &call).await?;
                return Ok(RouteReply::json::<202>(typed(held)?));
            }
            // (Before the change is told, so no names from before it word it.)
            if given.get("model").is_some() {
                bots.forget_model_names();
            }
            if given.get("jobBase").is_some() {
                return match bots.change_job(&id, given).await {
                    Ok(changed) => Ok(RouteReply::json::<200>(typed(changed)?)),
                    Err((409, changed)) => Ok(RouteReply::json::<409>(typed(changed)?)),
                    Err((status, said)) => Err(refused((status, said["message"].as_str().unwrap_or_default().to_owned()))),
                };
            }
            let changed = bots.change(&id, given).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(typed(changed)?))
        }
    });
    let here = bots.clone();
    routes.register::<delete::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            if let Some(moving) = bots.deleting_while_moving(&id) {
                return Err(refused((409, moving)));
            }
            if bots.lives_elsewhere(&id) {
                let (_, held) = hold(&bots, &id, held::Given::Delete, &call).await?;
                return Ok(RouteReply::json::<202>(typed(held)?));
            }
            let deleted = bots.delete(&id).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(typed(deleted)?))
        }
    });
    let here = bots.clone();
    routes.register::<arrived::Spec, _, _>(Access::Any, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            let settled = bots.settle(&id).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(typed(settled)?))
        }
    });
    let here = bots.clone();
    routes.register::<retell::Spec, _, _>(Access::Any, move |_| {
        let bots = here.clone();
        async move {
            bots.freshen_all().await;
            Ok(RouteReply::json::<200>(typed(serde_json::json!({}))?))
        }
    });
    let here = bots.clone();
    routes.register::<seen::Spec, _, _>(Access::Any, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            bots.seen_now(&id, super::seen::Look::of(&call.request.path)).await.map_err(refused)?;
            Ok(RouteReply::json::<200>(typed(serde_json::json!({}))?))
        }
    });
    routes.retire(keys_route, "Bots use this computer's integrations now.");
}

pub(super) fn register(bots: Bots, routes: &mut Registry, marketplace: Option<Arc<MarketplaceService>>) {
    page::register(&bots, routes);
    super::pins::register(&bots, routes);
    super::free_model::register(&bots, routes);
    register_changes(&bots, routes, marketplace);
    let here = bots.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |_| {
        let bots = here.clone();
        async move {
            let (value, _) = said(&bots).await?;
            let typed = serde_json::from_value(value).map_err(|error| {
                Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
            })?;
            Ok(RouteReply::json::<200>(typed))
        }
    });
    let here = bots;
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let bots = here.clone();
        async move {
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut mine = bots.changes();
                let mut wakes = bots.inner.wakes.changes();
                let mut sessions = bots.inner.sessions.clone();
                let mut peers = bots.inner.peers.clone();
                let hub = kuvo_os::watch::WatchHub::default();
                let mut files = kuvo_os::watch::FileSet::new(hub.clone());
                files.set_targets(vec![bots.inner.run.join("bots-seen/seen.json"), bots.inner.run.join(kuvo_store::link::NAME)],
                    vec![(bots.inner.run.join("bots-held"), false), (bots.inner.run.join("moves"), false)]);
                let mut bot_files = kuvo_os::watch::FileSet::new(hub);
                let mut chosen = kuvo_store::settings_store::changes(&bots.inner.home, &[kuvo_store::settings_store::PINS, kuvo_store::settings_store::SETUP_CHOICES]);
                bot_files.set_child_files(bots.inner.bots.clone(), ["bot.json", "session", "job.json", "MEMORY.md", "setup-state.json"]);
                let mut previous: Option<Value> = None;
                loop {
                    let (value, turns) = said(&bots).await.map_err(|_| std::io::Error::other("The bots couldn't be read."))?;
                    let now = kuvo_store::now_ms();
                    let peer_now = peers.now();
                    let view = peers.view();
                    let peer = view.next_standing_change(peer_now).into_iter().chain(view.next_activity_change(peer_now)).min()
                        .map(|at| now.saturating_add(at.saturating_sub(peer_now)));
                    let refused = value["refused"].as_array().into_iter().flatten().filter_map(|row| row["at"].as_f64())
                        .map(|at| (at.ceil() as i64).saturating_add(86_400_000)).min();
                    let deadline = [turns, peer, refused].into_iter().flatten().min();
                    if previous.as_ref() != Some(&value) {
                        let line = JsonLine::new(serde_json::from_value(value.clone())?)?;
                        previous = Some(value);
                        yield line;
                    }
                    tokio::select! {
                        () = call.cancel.cancelled() => break,
                        changed = mine.changed() => if changed.is_err() { break; },
                        changed = wakes.changed() => if changed.is_err() { break; },
                        _ = bot_files.changed() => {},
                        _ = files.changed() => {},
                        _ = chosen.changed() => {},
                        changed = sessions.changed() => if changed { timer_fires::sleep(Timer::BotsFollow, SETTLES).await; } else { break; },
                        changed = peers.changed() => if changed.is_err() { break; },
                        () = async { match deadline {
                            Some(at) => timer_fires::sleep(Timer::BotsFollow, Duration::from_millis(at.saturating_sub(kuvo_store::now_ms()).max(1) as u64)).await,
                            None => std::future::pending().await,
                        } } => {},
                    }
                }
            }))
        }
    });
}
