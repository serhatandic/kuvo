//! Read each section on the bot's own computer with the desktop caller's access.
use super::{Access, Bots, Refusal, Registry, RouteReply, StatusCode, Value, body_of, bot_of, said, typed};
use crate::bots::here::BotHere;
use crate::bots::memory::{self, Texts};
use crate::bots::{edit, primary};
use http_body_util::BodyExt;
use kuvo_protocol::bot_page;
use kuvo_protocol::routes::{
    delete_kuvo_bots_id_memory as remove_note, get_kuvo_bots_id_memory as notes, get_kuvo_bots_id_page as page,
    post_kuvo_bots_id_memory_restore as restore_note, put_kuvo_bots_id_memory as save_note,
};
use kuvo_server::{DispatchRequest, RouteCall};
use serde_json::json;

async fn read<T>(call: &RouteCall<T>, path: String) -> Value {
    let reply = call
        .dispatcher()
        .dispatch(
            DispatchRequest {
                method: http::Method::GET,
                path,
                headers: call.request.headers.clone(),
                body: Default::default(),
                caller: call.request.caller.clone(),
            },
            call.cancel.child_token(),
        )
        .await;
    if !reply.status.is_success() {
        return Value::Null;
    }
    reply
        .body
        .collect()
        .await
        .ok()
        .and_then(|body| serde_json::from_slice(&body.to_bytes()).ok())
        .unwrap_or_default()
}

fn refusal((status, said): (u16, Value)) -> Refusal {
    Refusal::new(StatusCode::from_u16(status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE), said["message"].as_str().unwrap_or_default())
}

/// What a read's address asks for.
fn asked<T>(call: &RouteCall<T>) -> Vec<(String, String)> {
    let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
    url::form_urlencoded::parse(query.as_bytes()).into_owned().collect()
}

fn gone() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, crate::bots::BOT_GONE)
}
fn failed(error: impl ToString) -> Refusal {
    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
}

pub(super) fn register(bots: &Bots, routes: &mut Registry) {
    let here = bots.clone();
    routes.register::<page::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            let (list, _) = said(&bots).await?;
            let bot = list["bots"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["id"] == id))
                .cloned()
                .ok_or_else(gone)?;
            let session = bot["session"]
                .as_str()
                .filter(|s| crate::wakes::folder::folder_name(s))
                .ok_or_else(gone)?
                .to_owned();
            let asked = asked(&call);
            let one = |name: &str| asked.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
            // COMPAT(2027-06-22): an app from before the page's tabs lists its work whole.
            let short = one("work").is_some_and(|work| work == "short");
            // (An app from before `bots.memory` reads the notes here.)
            let (selected, apart) = (one("memoryFile"), one("memory").is_some_and(|memory| memory == "apart"));
            let peers = bots.inner.peers.clone();
            let extra = tokio::task::spawn_blocking(move || {
                let here = BotHere::read(bots.bots_folder(), &id).ok_or_else(gone)?;
                let mut sections = vec![];
                if !apart {
                    sections.push(memory::section(&here, selected.as_deref()));
                }
                let role = primary::is_primary(&here.id).then(|| primary::role_said(&here.listed_name(), here.field("primarySetup").is_some()));
                Ok::<_, Refusal>((sections, edit::job_changed(&here), role))
            });
            let id = bot["id"].as_str().ok_or_else(gone)?;
            let (work, wakes, queue) = tokio::join!(
                read(&call, format!("kuvo/work?bot={id}")),
                read(&call, format!("kuvo/wakes/{session}")),
                read(&call, format!("kuvo/work-queue?owner=all&owners={id}&glance=1&counts=1"))
            );
            let view = peers.view();
            let mut answer = bot_page::page_with_computer_names(
                &bot, &work, &wakes, &queue, kuvo_store::now_ms() as f64,
                |key| Some(view.roster.member(&kuvo_wire::keys::decode_exact(key)?)?.name.as_str()),
            );
            let (sections, job_changed, role) = extra.await.map_err(failed)??;
            answer["sections"].as_array_mut().unwrap().extend(sections);
            if short {
                bot_page::short(&mut answer, work["ended"].as_u64().map(|ended| ended as usize));
            }
            if let Some(role) = role {
                answer["role"] = json!(role);
            }
            if let Some(at) = job_changed {
                answer["jobChanged"] = json!(at);
            }
            Ok(RouteReply::json::<200>(typed(answer)?))
        }
    });
    let here = bots.clone();
    routes.register::<notes::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            let (mut known, mut texts) = (None, Texts::Of(Vec::new()));
            for (key, value) in asked(&call) {
                match (key.as_str(), &mut texts) {
                    ("known", _) => known = Some(value),
                    ("texts", _) if value == "all" => texts = Texts::All,
                    ("text", Texts::Of(files)) => files.push(value),
                    _ => {}
                }
            }
            let read = tokio::task::spawn_blocking(move || {
                let here = BotHere::read(bots.bots_folder(), &id).filter(|_| !bots.lives_elsewhere(&id)).ok_or_else(gone)?;
                memory::list(&here, known.as_deref(), &texts).map_err(|_| failed("Couldn’t open the bot’s folder."))
            });
            Ok(RouteReply::json::<200>(typed(read.await.map_err(failed)??)?))
        }
    });
    let here = bots.clone();
    routes.register::<save_note::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            if bots.lives_elsewhere(&id) {
                return Ok(RouteReply::json::<409>(typed(json!({ "message": "Open the bot on its current computer to edit memory." }))?));
            }
            let given = body_of(&call);
            match bots.change_notes(&id, move |here| memory::save(here, given)).await {
                Ok(saved) => Ok(RouteReply::json::<200>(typed(saved)?)),
                // (With both versions, where there are two.)
                Err((409, changed)) => Ok(RouteReply::json::<409>(typed(changed)?)),
                Err(refused) => Err(refusal(refused)),
            }
        }
    });
    let here = bots.clone();
    routes.register::<remove_note::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            if bots.lives_elsewhere(&id) {
                return Ok(RouteReply::json::<409>(typed(json!({ "message": "Open the bot on its current computer to edit memory." }))?));
            }
            let (given, home) = (body_of(&call), bots.inner.home.clone());
            match bots.change_notes(&id, move |here| memory::remove(here, &home, given)).await {
                Ok(removed) => Ok(RouteReply::json::<200>(typed(removed)?)),
                Err((409, changed)) => Ok(RouteReply::json::<409>(typed(changed)?)),
                Err(refused) => Err(refusal(refused)),
            }
        }
    });
    let here = bots.clone();
    routes.register::<restore_note::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            if bots.lives_elsewhere(&id) {
                return Err(Refusal::new(StatusCode::CONFLICT, "Open the bot on its current computer to edit memory."));
            }
            let (given, home) = (body_of(&call), bots.inner.home.clone());
            match bots.change_notes(&id, move |here| memory::restore(here, &home, given["id"].as_str().unwrap_or_default())).await {
                Ok(back) => Ok(RouteReply::json::<200>(typed(back)?)),
                Err(refused) => Err(refusal(refused)),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn bot_page_memory_stays_under_the_bots_root() {
        let home = tempfile::tempdir().unwrap();
        let bots = home.path().join("bots");
        let outside = home.path().join("outside");
        std::fs::create_dir(&bots).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("session"), "ses_watch").unwrap();
        std::fs::write(outside.join("bot.json"), json!({"kuvo":1,"id":"bot_watch","name":"Watch"}).to_string()).unwrap();
        std::fs::write(outside.join("MEMORY.md"), "outside note").unwrap();
        std::os::unix::fs::symlink(&outside, bots.join("bot_watch")).unwrap();
        if let Some(bot) = BotHere::read(&bots, "bot_watch") {
            let memory = memory::section(&bot, None);
            assert_eq!(memory["rows"], json!([]));
        }
    }

    #[cfg(unix)]
    #[test]
    fn bot_page_refuses_another_bots_memory() {
        let home = tempfile::tempdir().unwrap();
        let bots = home.path().join("bots");
        let folder = bots.join("bot_watch");
        let sibling = bots.join("bot_other");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(folder.join("session"), "ses_watch").unwrap();
        std::fs::write(folder.join("bot.json"), json!({"kuvo":1,"id":"bot_watch","name":"Watch"}).to_string()).unwrap();
        std::fs::write(sibling.join("MEMORY.md"), "# Job\nPrivate").unwrap();
        std::os::unix::fs::symlink(sibling.join("MEMORY.md"), folder.join("MEMORY.md")).unwrap();
        let bot = BotHere::read(&bots, "bot_watch").unwrap();
        let memory = memory::section(&bot, None);
        assert_eq!(memory["rows"], json!([]));
        assert_eq!(memory["failed"], "Couldn’t read MEMORY.md.");
        assert_eq!(memory["note"], memory["failed"]);
        assert!(memory.get("empty").is_none());
        assert!(crate::bots::job::job_checked(&bot).is_err());
    }

    #[test]
    fn bot_page_preserves_actions_and_distinguishes_pending_from_empty() {
        let show = |work: Value, schedule: Value, queue: Value| {
            kuvo_protocol::bot_page::page(&json!({"id":"bot_a"}), &work, &schedule, &queue, 10000.)["sections"].clone()
        };
        let pending = show(Value::Null, Value::Null, Value::Null);
        assert!(
            pending
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s.get("empty").is_none() && s["note"].is_string())
        );
        let page = show(
            json!({"sessions":[{"session":"ses_a","state":"asking"}]}),
            json!({"wakes":[{"id":"a","cancelKey":"abc"}],"watches":[{"letters":"xyz","every":"10m"}]}),
            json!({"items":[{"id":"i1","status":"todo"},{"id":"i2","status":"done"}],"statuses":[{"id":"todo","closed":false},{"id":"done","closed":true}]}),
        );
        assert_eq!(page[0]["rows"][0]["kind"], "asking");
        assert_eq!(page[1]["rows"][0]["action"], "abc");
        assert_eq!(page[1]["rows"][1]["action"], "xyz");
        assert_eq!(page[2]["rows"].as_array().unwrap().len(), 1);
        assert_eq!(page[2]["rows"][0]["id"], "i1");
    }
}
