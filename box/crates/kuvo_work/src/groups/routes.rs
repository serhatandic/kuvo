//! Group routes use the resident's own group service without a split bridge.
use super::{changes, runner::Request, service::Groups, view};
use http::StatusCode;
use kuvo_protocol::routes::{
    delete_kuvo_groups_id as delete, get_kuvo_groups as list, get_kuvo_groups_events as lists,
    get_kuvo_groups_id as get, get_kuvo_groups_id_events as events,
    get_kuvo_groups_id_mentions as mentions, get_kuvo_groups_joinable as joinable,
    patch_kuvo_groups_id as edit, post_kuvo_groups as make, post_kuvo_groups_id as send,
    post_kuvo_groups_id_keep_going as keep, post_kuvo_groups_id_start as start,
    post_kuvo_groups_id_stop as stop, post_kuvo_groups_id_undo as undo,
    post_kuvo_groups_id_viewed as viewed,
};
use kuvo_server::{Access, Refusal, Registry, Reply, RouteReply};
use serde_json::{Value, json};

fn refusal(error: changes::Error) -> Refusal {
    Refusal::new(error.status, error.message)
}
fn missing() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "No such chat.")
}
fn body(call: &kuvo_server::RouteCall<()>) -> Value {
    serde_json::from_slice(&call.request.body).unwrap_or(Value::Null)
}
fn id(call: &kuvo_server::RouteCall<()>) -> Result<String, Refusal> {
    call.param("id")
        .filter(|id| super::store::group_id(id))
        .map(str::to_owned)
        .ok_or_else(missing)
}

fn next_words(value: &Value, list: bool) -> Option<i64> {
    use kuvo_protocol::display_words::{age, until};
    let now = kuvo_store::now_ms() as f64;
    let age_at = |value: &Value| {
        let age = age(value["time"].as_f64()? * 1000., now)?;
        if value["timeShort"].as_str() != Some(age.short.as_str()) { Some(now as i64) } else { age.changes_at }
    };
    if list {
        value["groups"].as_array().into_iter().flatten().flat_map(|row| {
            [age_at(&row["last"]), row["meeting"]["next"].as_f64().and_then(|at| {
                let due = until(at * 1000., now)?;
                if row["meeting"]["nextShort"].as_str() != Some(due.short.as_str()) { Some(now as i64) } else { due.changes_at }
            })]
        }).flatten().min()
    } else {
        value.as_array().into_iter().flatten().filter_map(age_at).min()
    }
}

async fn wait_words(at: Option<i64>) {
    match at {
        Some(at) => tokio::time::sleep(std::time::Duration::from_millis(at.saturating_sub(kuvo_store::now_ms()).max(1) as u64)).await,
        None => std::future::pending().await,
    }
}

fn line(value: &Value) -> std::io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

// Internal restore-review endpoint also exists on the reference box outside
// the public group contract. Only this computer's app can finish a review.
struct Review;
impl kuvo_protocol::RouteSpec for Review {
    type Body = ();
    const ROUTE: &'static kuvo_protocol::Route = &kuvo_protocol::Route {
        method: "POST",
        path: "kuvo/groups/:id/restore-review",
        feature: "groups",
        answers: &[],
        body: None,
    };
}
impl kuvo_protocol::JsonStatus<200> for Review {
    type Body = Value;
}

// These local calls have the same shapes as the former bridge's move port.
// The public client routes never expose a held group, and a peer cannot call
// this port directly: the move driver first admits the transfer.
macro_rules! move_route {
    ($name:ident,$method:literal,$path:literal) => {
        struct $name;
        impl kuvo_protocol::RouteSpec for $name {
            type Body = ();
            const ROUTE: &'static kuvo_protocol::Route = &kuvo_protocol::Route {
                method: $method,
                path: $path,
                feature: "groups",
                answers: &[],
                body: None,
            };
        }
        impl kuvo_protocol::JsonStatus<200> for $name {
            type Body = Value;
        }
    };
}
move_route!(MoveGet, "GET", "api/kuvo/groups/:id");
move_route!(MoveImport, "PUT", "api/kuvo/groups/:id");
move_route!(MoveHold, "POST", "api/kuvo/groups/:id/hold");
move_route!(MoveActivate, "POST", "api/kuvo/groups/:id/activate");
move_route!(MoveRelease, "POST", "api/kuvo/groups/:id/release");

fn move_data(snapshot: &super::runner::Snapshot) -> Value {
    let kept = &snapshot.kept;
    let state = &snapshot.state;
    let mut talk = json!({"discussing":state.discussing});
    if state.paused {
        talk["paused"] = true.into();
    }
    if let Some(speaking) = &state.speaking {
        talk["speaking"] = speaking.clone().into();
    }
    if !state.activity.is_empty() {
        talk["activity"] = json!(state.activity);
    }
    if !state.stopped.is_empty() {
        talk["stopped"] = json!(state.stopped);
    }
    let mut value = json!({"group":kept.record.group,"status":kept.record.status,"state":talk,"messages":kept.messages});
    if kept.record.restore_review {
        value["restoreReview"] = true.into();
    }
    value
}
fn register_moves(routes: &mut Registry, groups: &Groups) {
    let here = groups.clone();
    routes.register::<MoveGet, _, _>(Access::Internal, move |call| {
        let here = here.clone();
        async move {
            let snapshot = here.get(&id(&call)?).await.map_err(refusal)?.snapshot();
            Ok(RouteReply::json_as_kept::<200>(
                json!({"version":1,"data":move_data(&snapshot)}),
            ))
        }
    });
    let here = groups.clone();
    routes.register::<MoveImport, _, _>(Access::Internal, move |call| {
        let here = here.clone();
        async move {
            use super::store::{Group, Kept, Message, Record, Status};
            let id = id(&call)?;
            let given = body(&call);
            let invalid = || Refusal::new(StatusCode::BAD_REQUEST, "That isn't a group chat.");
            let group: Group =
                serde_json::from_value(given["group"].clone()).map_err(|_| invalid())?;
            if group.id != id {
                return Err(invalid());
            }
            let messages: Vec<Message> = if given["messages"].is_null() {
                vec![]
            } else {
                serde_json::from_value(given["messages"].clone()).map_err(|_| invalid())?
            };
            let mut record = Record::new(group);
            record.status = if given["status"] == "active" {
                Status::Active
            } else {
                Status::Held
            };
            record.move_import = given["moveImport"].as_str().map(str::to_owned);
            here.import(Kept { record, messages }, given["replace"] == true)
                .await
                .map_err(refusal)?;
            let snapshot = here.get(&id).await.map_err(refusal)?.snapshot();
            Ok(RouteReply::json_as_kept::<200>(
                json!({"data":move_data(&snapshot)}),
            ))
        }
    });
    let here = groups.clone();
    routes.register::<MoveHold, _, _>(Access::Internal, move |call| {
        let here = here.clone();
        async move {
            let data = here.hold(&id(&call)?).await.map_err(refusal)?;
            Ok(RouteReply::json_as_kept::<200>(json!({"data":data})))
        }
    });
    let here = groups.clone();
    routes.register::<MoveActivate, _, _>(Access::Internal, move |call| {
        let here = here.clone();
        async move {
            let id = id(&call)?;
            here.activate(&id).await.map_err(refusal)?;
            let snapshot = here.get(&id).await.map_err(refusal)?.snapshot();
            Ok(RouteReply::json_as_kept::<200>(
                json!({"data":move_data(&snapshot)}),
            ))
        }
    });
    let here = groups.clone();
    routes.register::<MoveRelease, _, _>(Access::Internal, move |call| {
        let here = here.clone();
        async move {
            here.release(
                &id(&call)?,
                body(&call)["moveImport"].as_str().map(str::to_owned),
            )
            .await
            .map_err(refusal)?;
            Ok(RouteReply::json_as_kept::<200>(json!({})))
        }
    });
}

pub fn register(routes: &mut Registry, groups: Groups) {
    register_moves(routes, &groups);
    let here = groups.clone();
    routes.register::<Review,_,_>(Access::LocalApp,move|call|{
        let here=here.clone();async move{
            let value=body(&call);
            let operation=value["operation"].as_str().filter(|id|(1..=80).contains(&id.len())&&id.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-'));
            let decision=serde_json::from_value::<super::store::ReviewDecision>(value["decision"].clone()).ok();
            let (Some(operation),Some(decision))=(operation,decision)else{return Err(Refusal::new(StatusCode::BAD_REQUEST,"Send an operation id and choose whether to resume or discard the recovered work."));};
            Ok(RouteReply::json_as_kept::<200>(here.request(&id(&call)?,Request::Review{operation:operation.into(),decision}).await.map_err(refusal)?))
        }
    });
    let here = groups.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |_| {
        let here = here.clone();
        async move { Ok(RouteReply::json_as_kept::<200>(here.list().await)) }
    });
    let here = groups.clone();
    routes.register::<lists::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::forwarded(Reply::stream(
                StatusCode::OK,
                "application/x-ndjson",
                async_stream::try_stream! {
                    let mut changed=here.changes();
                    let mut previous=None;
                    loop {
                        let value=here.list().await;
                        let words=next_words(&value,true);
                        if previous.as_ref()!=Some(&value) {
                            yield line(&value)?.into();
                            previous=Some(value);
                        }
                        tokio::select! {
                            _=call.cancel.cancelled()=>break,
                            outcome=changed.changed()=>if outcome.is_err(){break},
                            _=wait_words(words)=>{},
                        }
                    }
                },
            )))
        }
    });
    let here = groups.clone();
    routes.register::<joinable::Spec, _, _>(Access::Any, move |_| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                json!({"bots":here.members().into_iter().filter(|member|member.joinable).collect::<Vec<_>>()}),
            ))
        }
    });
    let here = groups.clone();
    routes.register::<make::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<201>(
                here.make(body(&call)).await.map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<get::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            let snapshot = here.get(&id(&call)?).await.map_err(refusal)?.snapshot();
            let chat = view::chat(&snapshot.kept, &here.members(), &snapshot.state, true)
                .ok_or_else(missing)?;
            Ok(RouteReply::json_as_kept::<200>(chat))
        }
    });
    let here = groups.clone();
    routes.register::<events::Spec,_,_>(Access::Any,move |call| {
        let here=here.clone();
        async move {
            let chat=here.get(&id(&call)?).await.map_err(refusal)?;
            if !chat.snapshot().kept.record.visible() {return Err(missing());}
            Ok(RouteReply::forwarded(Reply::stream(StatusCode::OK,"application/x-ndjson",async_stream::try_stream! {
                let mut changes=chat.changes();
                let mut catalog=here.changes();
                let mut previous_state=None::<Value>;
                let mut previous_messages=None::<Value>;
                let mut prior=None::<std::sync::Arc<super::runner::Snapshot>>;
                let mut refresh_words=false;
                loop {
                    let snapshot=changes.borrow_and_update().clone();
                    let read=refresh_words || prior.as_ref().is_none_or(|old|!std::sync::Arc::ptr_eq(&old.kept,&snapshot.kept)||old.state.stopped!=snapshot.state.stopped);
                    let members=if read{here.members()}else{Vec::new()};
                    let Some(mut state)=view::chat(&snapshot.kept,&members,&snapshot.state,read) else{break};
                    let messages=state.as_object_mut().and_then(|state|state.remove("messages"));
                    let new_messages=messages.as_ref().is_some_and(|messages|previous_messages.as_ref()!=Some(messages));
                    if previous_state.as_ref()!=Some(&state)||new_messages {
                        let mut next=state.clone();
                        if new_messages{next["messages"]=messages.clone().unwrap_or(Value::Null);previous_messages=messages;}
                        yield line(&next)?.into();
                        previous_state=Some(state);
                    }
                    prior=Some(snapshot);
                    let words=previous_messages.as_ref().and_then(|value|next_words(value,false));
                    refresh_words=tokio::select! {
                        _=call.cancel.cancelled()=>break,
                        outcome=changes.changed()=>if outcome.is_err(){break}else{false},
                        outcome=catalog.changed()=>if outcome.is_err(){break}else{false},
                        _=wait_words(words)=>true,
                    };
                }
            })))
        }
    });
    let here = groups.clone();
    routes.register::<edit::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                here.request(
                    &id(&call)?,
                    Request::Edit {
                        given: body(&call),
                        members: here.members(),
                        zone: here.zone(),
                    },
                )
                .await
                .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<send::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            let id = id(&call)?;
            let given = body(&call);
            let text = given["text"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Nothing to send."))?
                .to_owned();
            let snapshot = here.get(&id).await.map_err(refusal)?.snapshot();
            let members = here.members();
            let excluded = members
                .iter()
                .filter(|member| snapshot.kept.record.group.members.contains(&member.id))
                .map(|member| member.session.as_str())
                .collect();
            let named = here.directory().block(&text, &excluded);
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id, Request::Send { text, named, pasted: given.get("pasted").cloned() })
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<delete::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id(&call)?, Request::Delete)
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<stop::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id(&call)?, Request::Stop)
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<keep::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id(&call)?, Request::KeepGoing)
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<viewed::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id(&call)?, Request::Viewed)
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<undo::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            let given = body(&call);
            let message = given["message"].as_str().ok_or_else(missing)?.to_owned();
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id(&call)?, Request::Undo(message))
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups.clone();
    routes.register::<start::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = here.clone();
        async move {
            let given = body(&call);
            let message = given["message"].as_str().ok_or_else(missing)?.to_owned();
            Ok(RouteReply::json_as_kept::<200>(
                here.request(&id(&call)?, Request::StartWork(message))
                    .await
                    .map_err(refusal)?,
            ))
        }
    });
    let here = groups;
    routes.register::<mentions::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            let snapshot = here.get(&id(&call)?).await.map_err(refusal)?.snapshot();
            if !snapshot.kept.record.visible() {
                return Err(missing());
            }
            let members = here
                .members()
                .into_iter()
                .filter(|member| snapshot.kept.record.group.members.contains(&member.id))
                .collect::<Vec<_>>();
            let directory = here.directory();
            let query = call
                .request
                .path
                .split_once('?')
                .map_or("", |(_, query)| query);
            let mut words = String::new();
            let mut limit = 8usize;
            for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
                match name.as_ref() {
                    "q" => words = value.into_owned(),
                    "limit" => {
                        if let Ok(value) = value.parse::<usize>()
                            && value > 0
                        {
                            limit = value.min(20)
                        }
                    }
                    _ => (),
                }
            }
            Ok(RouteReply::json_as_kept::<200>(
                json!({"mentions":super::named::mentions(&words,&members,&directory.agents,limit)}),
            ))
        }
    });
}
