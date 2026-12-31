//! Mark Everything as Read on one computer, as a client asks for it. Session marks use the
//! same path as opening a conversation, group marks the group chat's own.
use std::{collections::BTreeSet, sync::Arc};

use futures_util::{StreamExt, stream};
use http::StatusCode;
use kuvo_engine::{Engine, LocalSessions, Read};
use kuvo_protocol::routes::post_kuvo_sessions_read as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};

use crate::{bots::{Bots, here::BotHere}, group_chats::GroupChatService};

pub fn register(
    routes: &mut Registry,
    engine: Engine,
    sessions: LocalSessions,
    bots: Bots,
    group_chats: Option<Arc<dyn GroupChatService>>,
) {
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let (engine, mut sessions, bots, group_chats) = (
            engine.clone(),
            sessions.clone(),
            bots.clone(),
            group_chats.clone(),
        );
        async move {
            let query = call
                .request
                .path
                .split_once('?')
                .map_or("", |(_, query)| query);
            let project = url::form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "project").then(|| value.into_owned()));
            if let Some(computer) = url::form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "computer").then(|| value.into_owned()))
            {
                let read = engine.mark_there(computer, None, project).await?;
                return Ok(RouteReply::json::<200>(route::Status200 { read: read.into() }));
            }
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

            // Group chats are in no project. Read them only for everything here.
            if project.is_none()
                && let Some(group_chats) = &group_chats
            {
                match group_chats.read_all().await {
                    Ok(chats) => read += chats,
                    Err(error) => {
                        eprintln!("Could not mark the group chats read: {error}");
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
