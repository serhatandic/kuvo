//! What an imported bot still needs: the API keys to add to the Vault, kept in its folder.
//! Each clears itself as a Vault item of that name is added, and once all of a bot's keys are in
//! place the reminder file is removed. Said per bot for its chat (`kuvo/bot-import/reminders`,
//! until dismissed) and for each finished row of an active or completed import run
//! (`kuvo/bot-import/run`). Channels are left out for now.
use super::{BotPlan, typed, words};
use crate::bots::{BOT_GONE, Bots, here::BotHere};
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_bot_import_reminders as list, post_kuvo_bot_import_reminders_dismiss as dismiss,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const FILE: &str = "import-reminder.json";

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    keys: Vec<String>,
}

/// Keeps the API key names `bot`, now the bot `id` here, still needs; a bot needing none has none.
pub(super) fn keep(bots: &Bots, id: &str, bot: &BotPlan) {
    keep_needs(bots, id, &words::needs(bot));
}

/// Keeps the raw API key names for bot `id`.
pub(super) fn keep_needs(bots: &Bots, id: &str, raw: &[String]) {
    let Some(here) = BotHere::read(bots.bots_folder(), id) else {
        return;
    };
    let mut kept = Kept::default();
    for name in raw {
        if !kept.keys.contains(name) {
            kept.keys.push(name.clone());
        }
    }
    let file = here.folder.join(FILE);
    if kept.keys.is_empty() {
        let _ = fs::remove_file(file);
        return;
    }
    if let Ok(bytes) = serde_json::to_vec(&kept) {
        let _ = kuvo_store::files::write_atomic(&file, &bytes);
    }
}

fn kept(folder: &Path) -> Option<Kept> {
    let file = folder.join(FILE);
    if !file.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let kept: Kept = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    (!kept.keys.is_empty()).then_some(kept)
}

/// Live check of Vault keys right now.
pub(super) async fn live_keys(bots: &Bots, keys: Vec<String>) -> BTreeSet<String> {
    match bots.vault() {
        Some(vault) if !keys.is_empty() => vault.named_items(keys).await.unwrap_or_default(),
        _ => BTreeSet::new(),
    }
}

/// Each bot here with keys kept: its id, name, look, folder, and each key with whether it's in the
/// Vault now.
struct Needing {
    id: String,
    name: String,
    look: Option<Value>,
    folder: PathBuf,
    needs: Vec<(String, bool)>,
}

async fn needing(bots: &Bots) -> Vec<Needing> {
    let mut found = Vec::new();
    for id in crate::wakes::folder::names(bots.bots_folder()) {
        let Some(bot) = BotHere::read(bots.bots_folder(), &id) else {
            continue;
        };
        let Some(kept) = kept(&bot.folder) else {
            continue;
        };
        let name = bot
            .described
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let look = bot.described.get("look").cloned();
        found.push((id, name, look, bot.folder, kept));
    }
    let keys: Vec<String> = found
        .iter()
        .flat_map(|(.., kept)| kept.keys.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let added = live_keys(bots, keys).await;
    found
        .into_iter()
        .map(|(id, name, look, folder, kept)| {
            let needs: Vec<(String, bool)> = kept
                .keys
                .into_iter()
                .map(|key| {
                    let done = added.contains(&key);
                    (key, done)
                })
                .collect();
            Needing {
                id,
                name,
                look,
                folder,
                needs,
            }
        })
        .collect()
}

/// For each key not yet in the Vault, every bot here that still needs it, so the Add Key sheet names
/// every bot it clears and carries their ids (the bots the key is then given to).
fn shared(needing: &[Needing]) -> BTreeMap<String, Vec<Value>> {
    let mut shared: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for bot in needing {
        for (name, done) in &bot.needs {
            if *done {
                continue;
            }
            let mut entry = json!({ "id": bot.id, "name": bot.name });
            if let Some(look) = &bot.look {
                entry["look"] = look.clone();
            }
            shared.entry(name.clone()).or_default().push(entry);
        }
    }
    shared
}

/// The same for every bot on this computer, also those brought over in an earlier run.
pub(super) async fn still_needing(bots: &Bots) -> BTreeMap<String, Vec<Value>> {
    shared(&needing(bots).await)
}

/// Lets go of what every one of its keys is in the Vault for.
fn settle(bots: &[Needing]) {
    for bot in bots {
        if bot.needs.iter().all(|(_, done)| *done) {
            let _ = fs::remove_file(bot.folder.join(FILE));
        }
    }
}

#[derive(Deserialize)]
struct Dismiss {
    bot: String,
}

pub(super) fn register(bots: &Bots, routes: &mut Registry) {
    let here = bots.clone();
    routes.register::<list::Spec, _, _>(Access::Desktop, move |_| {
        let bots = here.clone();
        async move {
            let needing = needing(&bots).await;
            let shared = shared(&needing);
            let said: Vec<Value> = needing
                .iter()
                .filter_map(|bot| {
                    let items: Vec<Value> = bot
                        .needs
                        .iter()
                        .filter(|(_, done)| !*done)
                        .map(|(need_name, done)| {
                            let bots = shared.get(need_name).cloned().unwrap_or_default();
                            words::need(need_name, *done, bots)
                        })
                        .collect();
                    if items.is_empty() {
                        return None;
                    }
                    Some(words::reminder(&bot.id, &bot.name, bot.look.as_ref(), items))
                })
                .collect();
            settle(&needing);
            Ok(RouteReply::json::<200>(typed(json!({ "reminders": said }))?))
        }
    });
    let here = bots.clone();
    routes.register::<dismiss::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        async move {
            let asked: Dismiss = serde_json::from_slice(&call.request.body)
                .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Name the bot."))?;
            let bot = BotHere::read(bots.bots_folder(), &asked.bot)
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, BOT_GONE))?;
            match fs::remove_file(bot.folder.join(FILE)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    return Err(Refusal::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "The reminder could not be dismissed.",
                    ));
                }
            }
            Ok(RouteReply::json::<200>(typed(json!({ "ok": true }))?))
        }
    });
}
