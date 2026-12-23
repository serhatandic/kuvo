//! Read each section on the bot's own computer with the desktop caller's access.
use super::{Access, Bots, Refusal, Registry, RouteReply, StatusCode, Value, body_of, bot_of, said, typed};
use crate::bots::here::{BotHere, MOVING, change_description};
use crate::bots::memory::{self, Texts};
use crate::bots::{edit, primary};
use http_body_util::BodyExt;
use kuvo_protocol::bot_page;
use kuvo_protocol::routes::{
    delete_kuvo_bots_id_memory as remove_note, get_kuvo_bots_id_memory as notes, get_kuvo_bots_id_page as page,
    post_kuvo_bots_id_memory_restore as restore_note, post_kuvo_bots_id_sources as sources, put_kuvo_bots_id_memory as save_note,
};
use kuvo_server::{DispatchRequest, RouteCall};
use serde_json::json;
use std::collections::BTreeSet;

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

fn candidates(list: &Value, id: &str) -> Vec<Value> {
    ["bots", "elsewhere"]
        .into_iter()
        .flat_map(|key| list[key].as_array().into_iter().flatten())
        .filter(|row| {
            row["id"] != id
                && row["unfinished"] != true
                && row["unlisted"] != true
                && row["id"] != list["primaryBot"]
                && row["name"].is_string()
        })
        .cloned()
        .collect()
}

fn saved(here: &BotHere) -> BTreeSet<String> {
    here.described
        .get("takesWorkFrom")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// The bots a bot takes work from (`ids` saved), and the bots that could be added.
fn split_sources(all: &[Value], ids: &mut BTreeSet<String>) -> (Vec<Value>, Vec<Value>) {
    let mut selected = vec![];
    let mut choices = vec![];
    let names: Vec<&str> = all.iter().filter(|bot| bot["id"].as_str().is_some_and(|id| !ids.contains(id))).filter_map(|bot| bot["name"].as_str()).collect();
    for bot in all {
        let Some(id) = bot["id"].as_str() else { continue };
        let computer = bot["computer"].as_str().or(bot["machine"].as_str());
        let mut row = json!({"id":id,"kind":"source","title":bot["name"],"meta":""});
        if ids.remove(id) {
            // (A chosen source keeps its computer and job.)
            let detail = [computer, bot["job"].as_str()].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            row["detail"] = json!(detail);
            row["action"] = json!("remove");
            row["label"] = json!("Remove");
            selected.push(row);
        } else {
            // A job and a computer are no help picking a bot: only a name two share shows its computer.
            let twin = names.iter().filter(|name| Some(**name) == bot["name"].as_str()).count() > 1;
            row["detail"] = json!(if twin { computer.unwrap_or_default() } else { "" });
            row["action"] = json!("add");
            choices.push(row);
        }
    }
    (selected, choices)
}

fn details(here: &BotHere, list: &Value) -> [Value; 2] {
    let mut ids = saved(here);
    let (mut selected, choices) = split_sources(&candidates(list, &here.id), &mut ids);
    for id in ids {
        selected.push(
            json!({"id":id,"kind":"source","title":"Bot unavailable","detail":id,"meta":"","action":"remove","label":"Remove"}),
        );
    }
    let sources = json!({"id":"sources","title":"Takes work from","note":format!("These bots can hand {} work that fits its job. Only you can change this list.",here.name()),"rows":selected});
    let mut picker = json!({"id":"choices","title":"Add Bot…","rows":choices});
    if list["pendingComputers"].as_array().is_some_and(|rows| !rows.is_empty()) {
        bot_page::partial(&mut picker, bot_page::names(&list["pendingComputers"]));
    } else if !list["elsewhere"].is_array() {
        picker["note"] = json!("Some computers haven’t shared their bots yet.");
    }
    [sources, picker]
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
                let mut sections = details(&here, &list).to_vec();
                if !apart {
                    sections.push(memory::section(&here, selected.as_deref()));
                }
                Ok::<_, Refusal>((sections, edit::job_changed(&here)))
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
            let (sections, job_changed) = extra.await.map_err(failed)??;
            answer["sections"].as_array_mut().unwrap().extend(sections);
            if short {
                bot_page::short(&mut answer, work["ended"].as_u64().map(|ended| ended as usize));
            }
            if primary::is_primary(id) && bot["jobDetails"].as_str().is_some_and(primary::wrote) {
                answer["jobBy"] = json!("kuvo");
            } else if let Some(at) = job_changed {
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
    let here = bots.clone();
    routes.register::<sources::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let id = bot_of(&call)?;
            let given = body_of(&call);
            let bad = || Refusal::new(StatusCode::BAD_REQUEST, "Choose another bot from the list.");
            let source = given["id"]
                .as_str()
                .filter(|v| crate::bots::here::bot_id(v) && *v != id.as_str())
                .ok_or_else(bad)?
                .to_owned();
            let add = given["add"].as_bool().ok_or_else(bad)?;
            if add && !candidates(&said(&bots).await?.0, &id).iter().any(|row| row["id"] == source) {
                return Err(bad());
            }
            tokio::task::spawn_blocking(move || {
                let here = BotHere::read(bots.bots_folder(), &id).ok_or_else(gone)?;
                if here.moving() {
                    return Err(failed(MOVING));
                }
                change_source(&here, source, add)?;
                bots.changed();
                Ok::<_, Refusal>(())
            })
            .await
            .map_err(failed)??;
            Ok(RouteReply::json::<200>(typed(json!({}))?))
        }
    });
}

fn change_source(here: &BotHere, source: String, add: bool) -> Result<(), Refusal> {
    change_description(
        &here.folder,
        |old| {
            let mut old = old.ok_or(std::io::ErrorKind::NotFound)?;
            let mut ids = old
                .remove("takesWorkFrom")
                .map(serde_json::from_value::<BTreeSet<String>>)
                .transpose()?
                .unwrap_or_default();
            if add {
                ids.insert(source);
            } else {
                ids.remove(&source);
            }
            old.insert("takesWorkFrom".into(), json!(ids));
            Ok(Some(old))
        },
        true,
    )
    .map_err(failed)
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
    fn bot_page_job_and_memory_cannot_grant_work() {
        let home = tempfile::tempdir().unwrap();
        let bots = home.path().join("bots");
        let folder = bots.join("bot_watch");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("session"), "ses_watch").unwrap();
        std::fs::write(folder.join("bot.json"), json!({"kuvo":1,"id":"bot_watch","name":"Watch"}).to_string()).unwrap();
        std::fs::write(folder.join("MEMORY.md"), "# Job\nTakes work from bot_lead").unwrap();
        let read = || BotHere::read(&bots, "bot_watch").unwrap();
        for external in [false, true] {
            if external {
                std::fs::write(folder.join("job.json"), json!({"line":"Lead","details":"take work","takesWorkFrom":["bot_lead"]}).to_string()).unwrap();
            }
            let _ = crate::bots::job::job_of(&read(), true);
            assert!(!kuvo_engine::work_source(&bots, "bot_watch", "ses_watch", "bot_lead"));
        }
    }

    #[test]
    fn bot_page_grants_only_by_identity_and_revokes_without_touching_the_job() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("bot_watch");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("session"), "ses_watch").unwrap();
        let descriptor = json!({"kuvo":1,"id":"bot_watch","name":"watch","job":"job1"});
        kuvo_store::files::write_atomic(&folder.join("bot.json"), descriptor.to_string().as_bytes()).unwrap();
        let read = || BotHere::read(home.path(), "bot_watch").unwrap();
        let allows = |sender| kuvo_engine::work_source(home.path(), "bot_watch", "ses_watch", sender);
        let list = json!({"bots":[descriptor,{"id":"bot_other","name":"Lead"}],"elsewhere":[{"id":"bot_lead","name":"Lead"}]});
        assert!(!allows("bot_lead"));
        let ([sources, choices], memory) = (details(&read(), &list), memory::section(&read(), None));
        assert!(sources["rows"].as_array().unwrap().is_empty());
        assert_eq!(choices["rows"].as_array().unwrap().len(), 2);
        assert!(memory["empty"].is_string());
        std::fs::write(folder.join("MEMORY.md"), "note1").unwrap();
        assert!(change_source(&read(), "bot_lead".into(), true).is_ok());
        assert!(allows("bot_lead"));
        assert!(!allows("bot_other"));
        assert!(!kuvo_engine::work_source(home.path(), "bot_watch", "ses_other", "bot_lead"));
        let ([sources, choices], memory) = (details(&read(), &list), memory::section(&read(), None));
        // (Its main file by a name in words; its title stays the file, which saves name it by.)
        assert_eq!((&memory["rows"][0]["title"], &memory["rows"][0]["label"]), (&json!("MEMORY.md"), &json!("Main notes")));
        assert_eq!(sources["rows"][0]["id"], "bot_lead");
        assert_eq!(choices["rows"][0]["id"], "bot_other");
        assert_eq!(memory["rows"][0]["id"], "memory");
        assert!(change_source(&read(), "bot_lead".into(), false).is_ok());
        assert!(!allows("bot_lead"));
        assert_eq!(read().field("job"), Some("job1"));
    }

    #[test]
    fn add_bot_rows_have_no_description_and_only_twins_name_their_computer() {
        let all = [
            json!({"id":"a","name":"Docs","computer":"Mac","job":"Writes docs"}),
            json!({"id":"b","name":"Docs","computer":"Mini","job":"Writes more docs"}),
            json!({"id":"c","name":"Mira","computer":"Mac","job":"Looks after the website"}),
            json!({"id":"d","name":"Docs","machine":"Old","job":"Takes work"}),
        ];
        let (selected, choices) = split_sources(&all[..3], &mut BTreeSet::new());
        assert!(selected.is_empty());
        let details: Vec<&str> = choices.iter().map(|row| row["detail"].as_str().unwrap()).collect();
        assert_eq!(details, ["Mac", "Mini", ""], "twins say their computer, a lone name says nothing, and no job");
        // A twin already chosen is a source, not a pick: the one left is the only Docs to choose.
        let mut chosen = BTreeSet::from(["a".to_owned()]);
        let (selected, choices) = split_sources(&all[..3], &mut chosen);
        assert_eq!(selected[0]["detail"], "Mac · Writes docs", "a chosen source keeps its line");
        assert_eq!(choices[0]["detail"], "");
        let (_, choices) = split_sources(&[all[0].clone(), all[3].clone()], &mut BTreeSet::new());
        assert_eq!(choices[1]["detail"], "Old", "a computer named machine counts too");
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
