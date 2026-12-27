//! Section descriptions and settings kept by the computer.
use super::*;
use kuvo_agents::session_view::Compaction;
use kuvo_store::settings_store;
use kuvo_protocol::settings_pages::{browser, damaged::{self, Damaged, Over}, models, sections};
use kuvo_setup::choices;
#[cfg(test)]
use kuvo_protocol::settings_pages::sections::Described;

pub async fn sections(ctx: &Context) -> Value {
    let computer = computer_title(ctx).await;
    json!({"sections":sections::listed().map(|s| s.listed(if s.id == Section::Computer.id() { &computer } else { s.title })).collect::<Vec<_>>()})
}

/// Asked by this computer's own app.
pub(super) fn from_here(ctx: &Context) -> bool {
    matches!(
        &ctx.request.caller,
        kuvo_server::Caller::Local(kuvo_server::Transport::Http {
            origin: kuvo_server::LocalOrigin::App,
            ..
        })
    )
}

pub(super) use kuvo_protocol::settings_pages::in_words;

pub(super) fn local_title() -> String {
    if kuvo_os::platform::ON_MAC || kuvo_os::platform::ON_WINDOWS {
        format!("This {}", kuvo_os::platform::KIND_NAME)
    } else {
        "This Computer".into()
    }
}

pub(super) async fn computer_title(ctx: &Context) -> String {
    if from_here(ctx) {
        local_title()
    } else {
        let info = ctx.ask(Method::GET, "kuvo/info", None).await.unwrap_or_default();
        info["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("This Computer").into()
    }
}

/// What a refused removal says of files that would be lost, if that's why (`files`).
pub(super) async fn lost_files(error: Refusal) -> Option<String> {
    let body = error.reply().body.collect().await.ok()?.to_bytes();
    let value = serde_json::from_slice::<Value>(&body).ok()?;
    value["files"].as_u64()?;
    value["message"].as_str().map(str::to_owned)
}

pub(super) async fn said(error: Refusal, fallback: &str) -> String {
    error
        .reply()
        .body
        .collect()
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes.to_bytes()).ok())
        .and_then(|v| {
            // (What's wrong with the file itself says more than what couldn't be done for it.)
            ["problem", "message"]
                .iter()
                .find_map(|at| v[*at].as_str().filter(|s| !s.is_empty()))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| fallback.into())
}

/// The card for a file of this computer's that can't be read now: opened by the app here, named elsewhere.
pub(super) async fn damaged(ctx: &Context, path: &std::path::Path, of: impl for<'a> FnOnce(&str, &'a str, Option<String>, Option<Over>) -> Damaged<'a>) -> Value {
    let opens = from_here(ctx).then(|| advanced::address(path)).flatten();
    let over = if path.ends_with(settings_store::FILE) { Some(over(ctx).await) } else { None };
    damaged::card(&of(&in_words(&computer_title(ctx).await), &crate::config::shown_root(path), opens, over))
}

/// What starting over with this computer's settings comes to.
async fn over(ctx: &Context) -> Over {
    let home = ctx.settings.home.clone();
    let all = tokio::task::spawn_blocking(move || settings_store::read(&home, settings_store::APPROVAL).is_err()).await.unwrap_or(true);
    let accepted = ctx.settings.setup.choices().unwrap_or_default();
    let back = accepted.fields.iter().any(|(key, value)| choices::whose(key).is_none_or(|whose| whose == accepted.own) && !value.is_null());
    let others = ctx.settings.peers.view().roster.members.len() > 1;
    let work = others && !accepted.fields.contains_key(&choices::of_computer(choices::OTHER_COMPUTERS, &accepted.own));
    let start = [choices::of_computer(choices::START, &accepted.own), choices::START.to_owned()].into_iter().find_map(|key| accepted.fields.get(&key)?.as_str());
    Over { back, full: start == Some("fullAccess"), others, work, mac: kuvo_os::mac_box::mac_home(&ctx.settings.home), all }
}

/// Starts over, once the person said yes: the file that can't be read is kept beside the new one.
async fn start_over(ctx: &Context) -> Result<(), Refusal> {
    let (paths, accepted) = (crate::config::ConfigPaths::for_home(&ctx.settings.home, kuvo_os::platform::ON_MAC), ctx.settings.setup.choices());
    let done = tokio::task::spawn_blocking(move || crate::setup_choices::start_over(&paths, accepted.as_ref())).await.map_err(io::Error::other).flatten();
    let Err(error) = done else { return Ok(()) };
    eprintln!("Kuvo could not start over with the settings here: {error}");
    let computer = in_words(&computer_title(ctx).await);
    let why = match error.kind() {
        io::ErrorKind::Interrupted => return Err(refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Kuvo couldn’t start over yet: the file on {computer} couldn’t be moved. It goes on with it by itself as soon as it can."))),
        io::ErrorKind::ResourceBusy => error.to_string(),
        io::ErrorKind::WouldBlock => format!("Another Kuvo on {computer} is still using its settings. Try again in a moment."),
        io::ErrorKind::StorageFull => format!("The disk of {computer} is full. Make room on it, then try again."),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => format!("Kuvo isn’t allowed to change its own folder on {computer} ({}).", crate::config::shown_root(&ctx.settings.home.join("box"))),
        _ => format!("The file on {computer} couldn’t be moved: {error}."),
    };
    Err(refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Kuvo couldn’t start over, and nothing was changed. {why}")))
}

/// The settings' card, where they can't be read. (What's wrong with them goes to the log.)
pub(super) async fn settings_damaged(ctx: &Context) -> Option<Value> {
    let home = ctx.settings.home.clone();
    let file = tokio::task::spawn_blocking(move || {
        let mac = kuvo_os::mac_box::mac_home(&home);
        let error = kuvo_store::settings::load(&home, mac).err()?;
        let file = kuvo_store::settings::unread(&home, mac);
        eprintln!("Kuvo could not read {}: {error}", file.display());
        Some(file)
    }).await.ok()??;
    Some(damaged(ctx, &file, damaged::settings).await)
}

/// The page of a section that couldn't be read: why, in one place.
pub(super) async fn unread_from(ctx: &Context, id: &str, title: &str, error: Refusal, fallback: &str) -> Value {
    match settings_damaged(ctx).await {
        Some(card) => stamped(page(id, title, vec![card])),
        None => unread(id, title, said(error, fallback).await),
    }
}

fn conversations(ctx: &Context) -> Value {
    let mut card = group("context", [(true, "compaction-bots"),
        (false, "compaction-sessions")].into_iter().map(|(bot, id)| {
        let choice = Compaction::global(&ctx.settings.home, bot);
        json!({
            "id":id,"title":if bot {"Bots' conversations"} else {"Sessions and chats"},"kind":"text",
            "unit":{"name":"k","factor":1000,"decimals":3,"rounding":"nearest"},
            "line":if choice == Compaction::Never { "Previous automatic summary setting is kept until you enter a number." } else { "Summarize at (k tokens). Smaller model windows summarize sooner." },
            "placeholder":if choice == Compaction::Never {"Previous setting"} else {"400"},
            "value":choice.field(),"can":true,
        })
    }).collect());
    card["title"] = json!("Context");
    page("conversations", "Conversations", vec![card])
}

async fn browser(ctx: &Context) -> Value {
    let settings = match ctx.ask(Method::GET, "kuvo/browser/settings", None).await {
        Ok(value) => value,
        Err(error) => {
            return unread(
                "browser",
                "Browser",
                format!(
                    "The browser's settings couldn't be read: {}",
                    said(error, "they didn't answer.").await
                ),
            );
        }
    };
    stamped(browser::page(&settings))
}

pub async fn read(ctx: &Context, section: Section) -> Value {
    match section {
        Section::Accounts => model_settings::accounts(ctx).await,
        Section::EveryAccount => every_account::read(ctx).await,
        Section::Updates => updates::read(ctx).await,
        Section::Models => model_settings::models(ctx).await,
        Section::Usage => model_settings::usage(ctx).await,
        Section::Clock => ctx.settings.setup.clock_page(),
        Section::Instructions => ctx.settings.setup.instructions_page(),
        Section::Conversations => conversations(ctx),
        Section::Activity => page("activity", "Activity Card", vec![activity::rows(&ctx.settings.usage)]),
        Section::Browser => browser(ctx).await,
        Section::Permissions => permissions::read(ctx).await,
        Section::Away => everywhere::away(ctx).await,
        Section::Storage => storage::read(ctx).await,
        Section::Worktrees => worktrees::read(ctx).await,
        Section::Archived => archived::read(ctx).await,
        Section::Skills => skills::read(ctx).await,
        Section::Agents => agents::read(ctx).await,
        Section::NewSessions => new_sessions::read(ctx).await,
        Section::Advanced => advanced::read(ctx).await,
        Section::Vault => vault::read(ctx).await,
        Section::Mcp => mcp::read(ctx).await,
        Section::Computer => computer::read(ctx).await,
    }
}

pub async fn change(
    ctx: &Context,
    section: Section,
    at: &Value,
    given: &Value,
) -> Result<Option<Value>, Refusal> {
    let value = &given["value"];
    match section {
        Section::Instructions => {
            return ctx
                .settings
                .setup
                .change_instructions(
                    value
                        .as_str()
                        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Give them as text."))?,
                    given["was"].as_str().unwrap_or_default(),
                )
                .await
                .map(Some);
        }
        Section::Clock => {
            return ctx
                .settings
                .setup
                .change_clock(
                    value.as_str().unwrap_or_default().to_owned(),
                    given["was"].as_str().unwrap_or_default().to_owned(),
                )
                .await
                .map(Some);
        }
        Section::Models if at["id"] == models::BOTS => {
            let on = value.as_bool().ok_or_else(|| bad("Give it as on or off."))?;
            let usage = &ctx.settings.usage;
            let mut kept = usage.bot_suggestions().ok_or_else(|| refused(StatusCode::SERVICE_UNAVAILABLE, "This setting couldn’t be read. Try again."))?;
            let before = kept.clone();
            kept.off = !on;
            usage.set_bot_suggestions(&before, &kept).await?;
        }
        Section::Models if at["id"] == models::ARCHIVE => model_settings::change_archive(ctx, value).await?,
        Section::Models if let Some(level) = at["id"].as_str().and_then(models::level) => model_settings::change_level(ctx, level, value).await?,
        Section::Models => model_settings::change_model(ctx, at, value).await?,
        Section::Usage => model_settings::change_usage(ctx, at, value).await?,
        Section::Activity => {
            activity::change(&ctx.settings.usage, at, value.as_bool().ok_or_else(|| bad("Give it as on or off."))?).await?;
        }
        Section::Conversations => {
            let bot = match at["id"].as_str() {
                Some("compaction-bots") => true,
                Some("compaction-sessions") => false,
                _ => return Err(bad("That isn't something to change.")),
            };
            let choice = Compaction::parse(value.as_str().ok_or_else(|| bad("Enter a number of tokens."))?).map_err(bad)?;
            if choice != Compaction::global(&ctx.settings.home, bot) {
                choice.write_global(&ctx.settings.home, bot).map_err(|e| {
                    refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn't be saved: {e}"))
                })?;
            }
        }
        Section::Permissions => permissions::change(ctx, at, value).await?,
        Section::Away => everywhere::change_away(ctx, at, value).await?,
        Section::Updates => updates::change(ctx, at, value).await?,
        Section::Storage => storage::change(ctx, at, given).await?,
        Section::Worktrees => worktrees::change(ctx, at, value).await?,
        Section::Skills => skills::change(ctx, at, value).await?,
        Section::NewSessions => new_sessions::change(ctx, at, value).await?,
        Section::Vault => vault::change(ctx, at, value).await?,
        Section::Mcp => mcp::change(ctx, at, value).await?,
        Section::Computer => computer::change(ctx, at, value).await?,
        Section::Browser => {
            let field = match at["id"].as_str() {
                Some("search-engine") => "searchEngine",
                Some("offers") => "offersToSave",
                _ => return Err(bad("That isn't something to change.")),
            };
            ctx.ask(
                Method::PATCH,
                "kuvo/browser/settings",
                Some(json!({field:value})),
            )
            .await?;
        }
        _ => return Err(bad("That isn't something to change.")),
    }
    Ok(None)
}

pub async fn act(
    ctx: &Context,
    section: Section,
    row: &Value,
    action: &Value,
    _values: &Value,
) -> Result<(), Refusal> {
    // (Nothing to do but read it anew, which the answer does.)
    if action["id"] == damaged::AGAIN {
        return Ok(());
    }
    if action["id"] == damaged::OVER {
        return start_over(ctx).await;
    }
    if section == Section::Accounts {
        return model_settings::act_account(ctx, row, action, _values).await;
    }
    if section == Section::EveryAccount {
        return every_account::act(ctx, row, action, _values).await;
    }
    if section == Section::Updates {
        return updates::act(ctx, row, action).await;
    }
    if section == Section::Permissions {
        return permissions::act(ctx, row, action, _values).await;
    }
    if section == Section::Vault {
        return vault::act(ctx, row, action, _values).await;
    }
    if section == Section::Agents {
        return agents::act(ctx, row, action, _values).await;
    }
    if section == Section::Mcp {
        return mcp::act(ctx, row, action, _values).await;
    }
    if section == Section::Archived {
        return archived::act(ctx, row, action).await;
    }
    if section == Section::Computer {
        return computer::act(ctx, row, action).await;
    }
    if section == Section::Storage {
        return storage::act(ctx, row, action, _values).await;
    }
    if section == Section::Skills {
        return skills::act(ctx, row, action, _values).await;
    }
    if section == Section::Browser {
        // A site said Never to, offered again (that one alone: one said Never to meanwhile stays).
        let site = row["id"].as_str().and_then(|id| id.strip_prefix("never-"));
        let (Some(site), "offer-again") = (site, action["id"].as_str().unwrap_or_default()) else {
            return Err(no_action());
        };
        let site = percent_encoding::utf8_percent_encode(site, percent_encoding::NON_ALPHANUMERIC);
        ctx.ask(Method::DELETE, &format!("kuvo/browser/settings/never/{site}"), None).await?;
        return Ok(());
    }
    Err(no_action())
}

pub async fn check(
    ctx: &Context,
    section: Section,
    row: &Value,
    action: &Value,
    values: &Value,
) -> Value {
    if section == Section::Permissions {
        return permissions::check(values);
    }
    if section == Section::Vault {
        return vault::check(ctx, row, action, values).await;
    }
    if section == Section::Agents {
        return agents::check(ctx, row, action, values).await;
    }
    if section == Section::Mcp {
        return mcp::check(ctx, row, action, values).await;
    }
    if section == Section::Skills {
        return skills::check(ctx, row, action, values).await;
    }
    json!({"fields":[],"ready":true})
}

/// What an agent may do on the Conversations page by itself (`marks`).
const CONVERSATION_MARKS: &[Marked] = &[does("compaction-bots", None), does("compaction-sessions", None)];

/// Each page's marks: what an agent may do with its rows and actions.
pub(super) fn marks(section: Section) -> &'static [Marked] {
    use kuvo_protocol::settings_pages as page;
    match section {
        Section::Clock => page::clock::MARKS,
        Section::Instructions => page::instructions::MARKS,
        Section::Activity => page::activity::MARKS,
        Section::Conversations => CONVERSATION_MARKS,
        Section::Permissions => page::permissions::MARKS,
        Section::Away => everywhere::AWAY_MARKS,
        Section::Browser => page::browser::MARKS,
        Section::Computer => page::computer::MARKS,
        Section::Worktrees => page::worktrees::MARKS,
        Section::Storage => page::storage::MARKS,
        Section::Archived => page::archived::MARKS,
        Section::NewSessions => page::new_sessions::MARKS,
        Section::Agents => page::agents::MARKS,
        Section::Vault => vault::MARKS,
        Section::Mcp => mcp::MARKS,
        Section::Skills => skills::MARKS,
        Section::Advanced => page::advanced::MARKS,
        Section::Accounts => page::accounts::MARKS,
        Section::EveryAccount => page::every_account::MARKS,
        Section::Updates => page::updates::MARKS,
        Section::Models => page::models::MARKS,
        Section::Usage => model_settings::USAGE_MARKS,
    }
}

#[cfg(test)]
mod description_tests {
    use super::*;
    #[test]
    fn permissions_search_and_description_use_current_words() {
        let Described { line, keywords, .. } = sections::described("permissions").expect("permissions");
        assert_eq!(*line, "How new sessions start, and what's always asked or never allowed, on every computer.");
        assert!(!keywords.join(" ").contains("sandbox"));
        for Described { id, title, group, line, keywords, .. } in sections::SECTIONS {
            assert!(!format!("{title} {group} {line} {}", keywords.join(" ")).to_lowercase().contains("sandbox"), "{id}");
        }
    }

    /// Every section this box has is described, in its order, and only those.
    #[test]
    fn the_sections_described_are_this_boxs_own_in_its_order() {
        let ids: Vec<&str> = sections::SECTIONS.iter().map(|section| section.id).collect();
        assert_eq!(ids, Section::ALL.map(Section::id));
    }
}
