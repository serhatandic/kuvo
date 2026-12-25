//! Mark all as read on one computer, as a client asks for it. Session marks use the
//! same path as opening a conversation; group marks use the group's own durable actor.
use std::collections::BTreeSet;

use futures_util::{StreamExt, stream};
use http::StatusCode;
use kuvo_engine::{Engine, LocalSessions, Read};
use kuvo_protocol::routes::post_kuvo_sessions_read as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};

use crate::{
    bots::{Bots, here::BotHere},
    groups::{runner::Request, service::Groups},
};

pub fn register(
    routes: &mut Registry,
    engine: Engine,
    sessions: LocalSessions,
    bots: Bots,
    groups: Option<Groups>,
) {
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let (engine, mut sessions, bots, groups) = (
            engine.clone(),
            sessions.clone(),
            bots.clone(),
            groups.clone(),
        );
        async move {
            let query = call
                .request
                .path
                .split_once('?')
                .map_or("", |(_, query)| query);
            let project = url::form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "project").then(|| value.into_owned()));
            let mut read = 0u64;
            let mut available = false;
            let mut incomplete = false;

            let clicked = kuvo_store::now_ms();
            let selected_bots = crate::wakes::folder::names(bots.bots_folder())
                .into_iter()
                .filter_map(|id| BotHere::read(bots.bots_folder(), &id))
                .filter(|bot| {
                    !bot.moving()
                        && project
                            .as_deref()
                            .is_none_or(|project| bot.field("project") == Some(project))
                })
                .collect::<Vec<_>>();
            let project_bots = selected_bots
                .iter()
                .map(|bot| bot.session.clone())
                .collect::<BTreeSet<_>>();
            // Wait for a list from the running source, not the previous resident's seed.
            if engine.agent_source().is_some()
                && let Some(targets) = sessions
                    .unread_conversations(project.as_deref(), &project_bots, &call.cancel)
                    .await
            {
                available = true;
                // Only the unread turn the list showed is marked, not a later one ending
                // during the operation. Limit simultaneous reads, without starting agents.
                let results = stream::iter(targets)
                    .map(|(id, idle)| {
                        let engine = engine.clone();
                        async move { engine.mark_read(&id, Some(idle)).await }
                    })
                    .buffer_unordered(8);
                futures_util::pin_mut!(results);
                while let Some(result) = results.next().await {
                    match result {
                        Ok(Read::Now) => read += 1,
                        Ok(Read::Already) => {}
                        Ok(Read::Missing) | Err(_) => incomplete = true,
                    }
                }
                // A bot's badge also represents its delegated work. Mark only the selected
                // bots seen, without reading their conversations in other projects for them.
                let bots = bots.clone();
                let seen = tokio::task::spawn_blocking(move || {
                    let mut complete = true;
                    for bot in selected_bots {
                        if let Err(error) = bots.note_seen(&bot.id, clicked, crate::bots::seen::Look::Still) {
                            eprintln!("Could not mark bot {} seen: {error}", bot.id);
                            complete = false;
                        }
                    }
                    bots.changed();
                    complete
                })
                .await;
                incomplete |= !matches!(seen, Ok(true));
                sessions.request_read_refresh();
            } else {
                incomplete = true;
            }

            // Groups are not filed under projects. Read them only for the all-computer scope.
            if project.is_none()
                && let Some(groups) = groups
            {
                available = true;
                let listed = groups.list().await;
                for group in listed["groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|group| group["unread"] == true)
                {
                    let Some(id) = group["id"].as_str() else {
                        continue;
                    };
                    if groups.request(id, Request::Viewed).await.is_ok() {
                        read += 1;
                    } else {
                        incomplete = true;
                    }
                }
            }
            if !available || incomplete {
                return Err(Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    if available {
                        "Some conversations couldn’t be marked as read just now. Try again in a moment."
                    } else {
                        "Nothing here could be read just now. Try again in a moment."
                    },
                ));
            }
            Ok(RouteReply::json::<200>(route::Status200 {
                read: read.into(),
            }))
        }
    });
}
