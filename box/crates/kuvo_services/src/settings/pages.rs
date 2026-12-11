//! Section descriptions and settings kept by the computer.
use super::*;
use kuvo_agents::session_view::Compaction;
use kuvo_protocol::settings_pages::{git, sections};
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

pub(super) async fn computer_title(ctx: &Context) -> String {
    let here = from_here(ctx);
    let info = ctx
        .ask(Method::GET, "kuvo/info", None)
        .await
        .unwrap_or_default();
    if here {
        // (As the system calls it: This Mac, This PC; Linux's has no name of its own.)
        if kuvo_os::platform::ON_MAC || kuvo_os::platform::ON_WINDOWS {
            format!("This {}", kuvo_os::platform::KIND_NAME)
        } else {
            "This Computer".into()
        }
    } else {
        info["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("This Computer")
            .into()
    }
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
            v["message"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| fallback.into())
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

async fn git(ctx: &Context) -> Value {
    match ctx.ask(Method::GET, "kuvo/config", None).await {
        Ok(config) => stamped(git::page(&config)),
        Err(error) => unread("git", "Git", said(error, "This computer's settings couldn't be read.").await),
    }
}

/// A group with its heading.
fn titled(mut group: Value, title: &str) -> Value {
    group["title"] = json!(title);
    group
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
    let engines = settings["searchEngines"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| json!({"id":e["id"],"title":e["title"]}))
        .collect::<Vec<_>>();
    let never = settings["never"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|host| json!({"id":format!("never-{host}"),"title":host,"kind":"actions","actions":[{"id":"offer-again","title":"Offer Again"}]})).collect::<Vec<_>>();
    page(
        "browser",
        "Browser",
        vec![
            titled(group(
                "browser",
                vec![
                    json!({"id":"search-engine","title":"Search engine","line":"For anything typed in the address field that isn't an address.","kind":"choice","value":settings["searchEngine"],"choices":engines,"can":true}),
                    json!({"id":"tidies","title":"Close agents' tabs you haven't looked at","line":"An hour after an agent last used one, so tabs don't pile up.","kind":"switch","value":settings["tidiesAgentTabs"] == true,"can":true}),
                    json!({"id":"offers","title":"Offer to save sign-ins","line":"When you sign in to a site in the browser.","kind":"switch","value":settings["offersToSave"] == true,"can":true}),
                ],
            ), "Browsing"),
            group(
                "never",
                vec![
                    json!({"id":"never","title":"Never Offered","line":"Sites you said Never to when it offered to save a sign-in.","kind":"list","empty":"None yet.","items":never}),
                ],
            ),
        ],
    )
}

pub async fn read(ctx: &Context, section: Section) -> Value {
    match section {
        Section::Accounts => model_settings::accounts(ctx).await,
        Section::Models => model_settings::models(ctx).await,
        Section::Usage => model_settings::usage(ctx).await,
        Section::Clock => ctx.settings.setup.clock_page(),
        Section::Instructions => ctx.settings.setup.instructions_page(),
        Section::Conversations => conversations(ctx),
        Section::Activity => page("activity", "Activity Card", vec![activity::rows(&ctx.settings.usage)]),
        Section::Git => git(ctx).await,
        Section::Browser => browser(ctx).await,
        Section::Permissions => permissions::read(ctx).await,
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
        Section::Git => {
            let def = git::ROWS
                .iter()
                .find(|r| at["id"] == r.id)
                .ok_or_else(|| bad("That isn't something to change."))?;
            let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
            let actual = git::value(def, config.get(def.key));
            if at["value"] != actual {
                return Err(stale(git(ctx).await));
            }
            let value = git::value(def, Some(value));
            let result = ctx
                .ask(
                    Method::PATCH,
                    "kuvo/config",
                    Some(
                        json!({"changes":[{"path":[def.key],"value":value,"was":config[def.key]}]}),
                    ),
                )
                .await;
            result?;
        }
        Section::Permissions => permissions::change(ctx, at, value).await?,
        Section::Storage => storage::change(ctx, at, given).await?,
        Section::Worktrees => worktrees::change(ctx, at, value).await?,
        Section::Skills => skills::change(ctx, at, value).await?,
        Section::Agents => agents::change(ctx, at, value).await?,
        Section::NewSessions => new_sessions::change(ctx, at, value).await?,
        Section::Vault => vault::change(ctx, at, value).await?,
        Section::Mcp => mcp::change(ctx, at, value).await?,
        Section::Computer => computer::change(ctx, at, value).await?,
        Section::Browser => {
            let field = match at["id"].as_str() {
                Some("search-engine") => "searchEngine",
                Some("tidies") => "tidiesAgentTabs",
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
    if section == Section::Accounts {
        return model_settings::act_account(ctx, row, action, _values).await;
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
    if section == Section::Worktrees {
        return worktrees::act(ctx, row, action).await;
    }
    if section == Section::Computer {
        return computer::act(ctx, row, action).await;
    }
    if section == Section::Storage {
        return storage::act(ctx, row, action).await;
    }
    if section == Section::Skills {
        return skills::act(ctx, row, action, _values).await;
    }
    if section == Section::Advanced {
        return advanced::act(ctx, row, action).await;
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

#[cfg(test)]
mod description_tests {
    use super::*;
    #[test]
    fn permissions_search_and_description_use_current_words() {
        let Described { line, keywords, .. } = sections::described("permissions").expect("permissions");
        assert_eq!(*line, "The mode new sessions start in and what agents may do without asking.");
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
