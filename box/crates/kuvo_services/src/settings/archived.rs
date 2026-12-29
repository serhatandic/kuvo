//! Local archived-session actions use the session menu and its confirmation revision.
use super::pages::said;
use super::*;
use kuvo_protocol::settings_pages::archived;
fn encoded(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}
pub(super) async fn read_here(ctx: &Context) -> Result<Value, Refusal> {
    let list = ctx.ask(Method::GET, "kuvo/sessions/list", None).await?;
    if list["pending"].as_array().is_some_and(|p| !p.is_empty()) {
        return Err(refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Some sessions can't be read right now. Try again in a moment.",
        ));
    }
    let archived_groups = list["archivedGroups"].as_array().into_iter().flatten();
    let ids: Vec<_> = archived_groups.clone()
        .flat_map(|group| group["sessions"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    // The list's updated is last use. Only the deletion reading has the revision
    // checked by both actions, including changes made after the last turn.
    let all = if ids.is_empty() {
        None
    } else {
        Some(ctx.ask(Method::POST, "kuvo/sessions/deletes", Some(json!({"sessions": ids, "each": true}))).await?)
    };
    let zone = ctx
        .settings
        .setup
        .time_zone()
        .and_then(|(name, _)| jiff::tz::TimeZone::get(&name).ok())
        .unwrap_or_else(jiff::tz::TimeZone::system);
    let mut groups = Vec::new();
    for group in archived_groups {
        let mut sessions = Vec::new();
        for id in group["sessions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let was = all.as_ref().map(|all| &all["each"][id]["was"])
                .filter(|was| was["archived"] == true)
                .ok_or_else(|| refused(StatusCode::CONFLICT, CHANGED_SINCE))?;
            let facts = &list["sessions"][id];
            let menu = ctx.ask(Method::GET, &format!("kuvo/sessions/{}/actions", encoded(id)), None).await?;
            let when = facts["updated"]
                .as_i64()
                .and_then(|at| jiff::Timestamp::from_millisecond(at).ok())
                .map(|at| at.to_zoned(zone.clone()).strftime(archived::WHEN).to_string())
                .unwrap_or_default();
            sessions.push(archived::Session { id: id.to_owned(), title: facts["title"].as_str().map(str::to_owned), was: was.clone(), when, menu });
        }
        groups.push(archived::Group {
            kind: group["kind"].as_str().unwrap_or_default().to_owned(),
            directory: group["directory"].as_str().unwrap_or_default().to_owned(),
            title: group["title"].clone(),
            sessions,
        });
    }
    Ok(stamped(archived::page(&groups, all.as_ref())))
}
pub async fn read(ctx: &Context) -> Value {
    let page = match read_here(ctx).await {
        Ok(page) => page,
        Err(e) => unread(
            "archived",
            "Archived Sessions",
            said(e, "This computer’s settings couldn’t be read.").await,
        ),
    };
    merged(ctx, page)
}

fn merged(ctx: &Context, mut page: Value) -> Value {
    let view = ctx.settings.peers.view();
    let local = json!(view.roster.local());
    let Some(groups) = page["groups"].as_array_mut() else {
        return page;
    };
    let here = groups.len();
    for group in groups.iter_mut() {
        for row in group["rows"].as_array_mut().into_iter().flatten() {
            row["computer"] = local.clone();
            for item in row
                .get_mut("items")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                item["computer"] = local.clone();
            }
        }
    }
    for peer in view.archives(ctx.settings.peers.now()) {
        let computer = json!(peer.computer);
        let key = &peer.computer.id;
        let away = peer.standing.away() && !kuvo_wire::keys::decode_exact::<32>(key)
            .is_some_and(|key| view.wakes_by_itself(&key));
        let stamp = |mut source: Value, id: String, session: Option<&str>| {
            source["id"] = json!(id);
            source["computer"] = computer.clone();
            source["away"] = json!(away);
            if let Some(at) = peer.standing.last_seen() {
                source["lastSeen"] = json!(at);
            }
            if let Some(session) = session {
                source["value"] =
                    json!({"peer":key,"session":session,"revision":source["revision"]});
                if away {
                    source["actions"] = json!([]);
                }
            }
            row(source)
        };
        for mut copied in serde_json::to_value(&peer.copy.groups).ok().and_then(|groups| groups.as_array().cloned()).unwrap_or_default() {
            let own = copied["id"].as_str().unwrap_or_default().to_owned();
            let id = format!("{key}:{own}");
            if own == "archive-controls" {
                let Some(source) = copied["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|r| r["id"] == "delete-all")
                else {
                    continue;
                };
                let Some(states) = source["value"].as_array().filter(|s| !s.is_empty()) else {
                    continue;
                };
                if away
                    || states.iter().any(|s| {
                        s["id"]
                            .as_str()
                            .is_none_or(|id| view.archive_moved(key, id))
                    })
                {
                    continue;
                }
                let Some(session) = states[0]["id"].as_str() else {
                    continue;
                };
                groups.push(json!({"id":id,"title":peer.computer.name,"rows":[stamp(source.clone(),format!("delete-all-{key}"),Some(session))]}));
                continue;
            }
            let rows = copied["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|source| {
                    let items = source["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|entry| {
                            let session = entry["id"].as_str()?.strip_prefix("session-")?;
                            if view.archive_moved(key, session) {
                                return None;
                            }
                            Some(stamp(
                                entry.clone(),
                                format!("session-{key}:{session}"),
                                Some(session),
                            ))
                        })
                        .collect::<Vec<_>>();
                    if items.is_empty() {
                        return None;
                    }
                    let mut source = source.clone();
                    source["items"] = json!(items);
                    let id = format!("{key}:{}", source["id"].as_str()?);
                    Some(stamp(source, id, None))
                })
                .collect::<Vec<_>>();
            if !rows.is_empty() {
                copied["rows"] = json!(rows);
                copied["id"] = json!(id);
                groups.push(copied);
            }
        }
    }
    let added = groups.len() > here;
    page["pendingComputers"] = json!(view.pending_archives());
    if added && let Some(notes) = page.get_mut("notes").and_then(Value::as_array_mut) {
        notes.retain(|note| note["tone"] != "quiet");
    }
    page
}

pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
    if let Some(peer) = at["value"]["peer"].as_str() {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let key: [u8; 32] = URL_SAFE_NO_PAD
            .decode(peer)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(no_action)?;
        let session = at["value"]["session"].as_str().ok_or_else(no_action)?;
        let revision = at["value"]["revision"].as_str().ok_or_else(no_action)?;
        let action = action["id"].as_str().ok_or_else(no_action)?;
        let view = ctx.settings.peers.view();
        let computer = view
            .roster
            .member(&key)
            .filter(|_| (!view.away(&key) || view.wakes_by_itself(&key)) && !view.archive_moved(peer, session))
            .ok_or_else(|| refused(StatusCode::CONFLICT, CHANGED_SINCE))?;
        return ctx
            .settings
            .archive_forward
            .write(
                key,
                json!({"key":peer,"name":computer.name,"kind":computer.kind}),
                session,
                action,
                revision,
                ctx.asker(),
            )
            .await;
    }
    if at["id"] == "delete-all" && action["id"] == "delete-all" {
        for state in at["value"].as_array().into_iter().flatten() {
            let id = state["id"].as_str().ok_or_else(no_action)?;
            ctx.ask(
                Method::DELETE,
                &format!("kuvo/sessions/{}", encoded(id)),
                Some(json!({"was":state["was"]})),
            )
            .await?;
        }
        return Ok(());
    }
    let id = at["id"]
        .as_str()
        .and_then(|s| s.strip_prefix("session-"))
        .ok_or_else(no_action)?;
    let route = format!("kuvo/sessions/{}", encoded(id));
    match action["id"].as_str() {
        Some("delete") => {
            ctx.ask(Method::DELETE, &route, Some(json!({"was":at["value"]})))
                .await?;
        }
        Some("unarchive") => {
            ctx.ask(
                Method::POST,
                &format!("{route}/archive"),
                Some(json!({"archived":false,"was":at["value"]})),
            )
            .await?;
        }
        _ => return Err(no_action()),
    }
    Ok(())
}
