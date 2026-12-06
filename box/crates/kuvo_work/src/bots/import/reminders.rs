//! What an imported bot still needs: the keys to add to the Vault and the channels to connect
//! again, kept in its folder. Each ticks itself off as it's done (a vault item of that name, an
//! integration of that name in the settings), and once all of a bot's are done they're let go.
//! Said per bot for its page (`kuvo/bot-import/reminders`, until dismissed), and merged across
//! bots as Still to do (`kuvo/bot-import/todo`).
use super::{BotPlan, typed, words};
use crate::bots::{BOT_GONE, Bots, here::BotHere};
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_bot_import_reminders as list, get_kuvo_bot_import_todo as todo,
    post_kuvo_bot_import_reminders_dismiss as dismiss,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_services::config::{SERVERS, SettingsRead, map_value_at};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const FILE: &str = "import-reminder.json";

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    keys: Vec<String>,
    channels: Vec<String>,
}

/// Keeps what `bot`, now the bot `id` here, still needs; a bot that needs nothing has none.
pub(super) fn keep(bots: &Bots, id: &str, bot: &BotPlan) {
    let Some(here) = BotHere::read(bots.bots_folder(), id) else {
        return;
    };
    let mut kept = Kept::default();
    for (kind, name) in words::needs(bot) {
        if kind == words::KEY {
            kept.keys.push(name)
        } else {
            kept.channels.push(name)
        }
    }
    let file = here.folder.join(FILE);
    if kept.keys.is_empty() && kept.channels.is_empty() {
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
    (!kept.keys.is_empty() || !kept.channels.is_empty()).then_some(kept)
}

/// Each bot here with something kept: its id, name, folder, and each need with whether it's
/// done now.
struct Needing {
    id: String,
    name: String,
    folder: PathBuf,
    needs: Vec<(u8, String, bool)>,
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
        found.push((id, name, bot.folder, kept));
    }
    let keys: Vec<String> = found
        .iter()
        .flat_map(|(.., kept)| kept.keys.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let added = match bots.vault() {
        Some(vault) if !keys.is_empty() => vault.named_items(keys).await.unwrap_or_default(),
        _ => BTreeSet::new(),
    };
    // The turned-on integrations' names, to tick a channel off by.
    let connected: Vec<String> = match bots.config().read_settings() {
        SettingsRead::Ok(settings) => map_value_at(&settings, SERVERS)
            .and_then(Value::as_object)
            .map(|servers| {
                servers
                    .iter()
                    .filter(|(_, v)| v["disabled"] != true)
                    .map(|(k, _)| letters(k))
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    found
        .into_iter()
        .map(|(id, name, folder, kept)| {
            let mut needs: Vec<(u8, String, bool)> = kept
                .keys
                .into_iter()
                .map(|key| {
                    let done = added.contains(&key);
                    (words::KEY, key, done)
                })
                .collect();
            needs.extend(kept.channels.into_iter().map(|channel| {
                let done = connected_again(&channel, &connected);
                (words::CHANNEL, channel, done)
            }));
            Needing {
                id,
                name,
                folder,
                needs,
            }
        })
        .collect()
}

/// A name's letters and digits, lowercased: how a channel and an integration are matched.
fn letters(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a channel is connected again: a turned-on integration of its name (letters and digits
/// compared, so "Garden chat" is `garden-chat`), not one that only holds its letters.
fn connected_again(channel: &str, connected: &[String]) -> bool {
    let wanted = letters(channel);
    !wanted.is_empty() && connected.iter().any(|server| *server == wanted)
}

/// Lets go of what every one of its needs is done for: a done list ticks off once, then clears.
fn settle(bots: &[Needing]) {
    for bot in bots {
        if bot.needs.iter().all(|(.., done)| *done) {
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
            let said: Vec<Value> = needing
                .iter()
                .map(|bot| words::reminder(&bot.id, &bot.name, &bot.needs))
                .collect();
            settle(&needing);
            Ok(RouteReply::json::<200>(typed(json!({ "reminders": said }))?))
        }
    });
    let here = bots.clone();
    routes.register::<todo::Spec, _, _>(Access::Desktop, move |_| {
        let bots = here.clone();
        async move {
            let needing = needing(&bots).await;
            let flat: Vec<(String, String, u8, String, bool)> = needing
                .iter()
                .flat_map(|bot| {
                    bot.needs.iter().map(|(kind, name, done)| {
                        (bot.id.clone(), bot.name.clone(), *kind, name.clone(), *done)
                    })
                })
                .collect();
            let items = words::todo(&flat);
            let said = words::left(&items);
            // (All done: said once with every row ticked, then let go.)
            if !needing.is_empty() && needing.iter().all(|bot| bot.needs.iter().all(|(.., done)| *done)) {
                settle(&needing);
            }
            Ok(RouteReply::json::<200>(typed(json!({ "items": items, "said": said }))?))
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_channel_is_connected_again_by_an_integration_of_its_own_name_only() {
        let connected: Vec<String> = ["garden-chat", "linux-tools", "googlechat", "exa"].iter().map(|k| super::letters(k)).collect();
        assert!(super::connected_again("Garden chat", &connected));
        for channel in ["X", "Chat", "Slack", ""] {
            assert!(!super::connected_again(channel, &connected), "{channel}");
        }
    }
}
