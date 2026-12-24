//! Your subagents.
use super::pages::{computer_title, unread_from};
use super::*;
use kuvo_agents::accounts::AgentKind;
use kuvo_protocol::settings_pages::agents;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// The coding agents of yours, on any computer, that hear what a subagent may do and can't be held
/// to it: the others take its rules with it.
async fn only_told(ctx: &Context) -> Vec<String> {
    let catalog = model_settings::catalog(ctx).await.ok();
    let own = catalog.as_ref().and_then(|catalog| catalog["agents"].as_array()).map(Vec::as_slice);
    let peers = &ctx.settings.peers;
    let view = peers.view();
    let told = view.accounts(peers.now());
    let lists: Vec<Option<&[Value]>> = told.iter().map(|each| if each.origin.here { own } else { each.accounts.as_ref().map(|accounts| &accounts.rows[..]) }).collect();
    permissions::set_up(&lists).into_iter().filter(|kind| !matches!(kind, AgentKind::Claude | AgentKind::OpenCode)).map(|kind| kind.display_name().to_owned()).collect()
}

async fn facts(ctx: &Context) -> Result<agents::Facts, Refusal> {
    let home = ctx.settings.home.clone();
    let (config, agents) = tokio::task::spawn_blocking(move || {
        let mac = kuvo_os::mac_box::mac_home(&home);
        let config = kuvo_store::settings::value(&home, mac)?;
        let agents = kuvo_store::subagents::initialize(&home, mac, None)?;
        Ok::<_, std::io::Error>((config, agents))
    }).await.map_err(|error| bad(error.to_string()))?.map_err(|error| bad(error.to_string()))?;
    let mut config = config;
    config["agents"] = Value::Object(agents);
    let models = ctx.settings.engine.settings_models().await;
    let models = models.map(|models| {
        models.into_iter().map(|model| {
            let mut choice = json!({
                "id":format!("{}/{}",model.provider,model.id),"title":model.name,"line":model.provider,
                "model":{"providerID":model.provider,"id":model.id}
            });
            if let Some(provider) = model.picker_provider {
                choice["modelProvider"] = provider;
            }
            choice
        }).collect()
    });
    let (computer, only_told) = tokio::join!(computer_title(ctx), only_told(ctx));
    Ok(agents::Facts { config, models, computer, only_told })
}
pub async fn read(ctx: &Context) -> Value {
    let known = match facts(ctx).await {
        Ok(v) => v,
        Err(e) => {
            return unread_from(ctx, "agents", "Subagents", e, "This computer’s settings couldn’t be read.").await;
        }
    };
    let claude = ctx.ask(Method::GET, "kuvo/claude-code", None).await.ok();
    let claude_agents = claude
        .as_ref()
        .and_then(|claude| claude["agents"].as_array())
        .map(Vec::as_slice);
    stamped(agents::page(&known, claude_agents))
}
pub async fn check(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Value {
    let Ok(known) = facts(ctx).await else {
        return json!({"ready":false,"fields":[]});
    };
    let id = if action["id"] == "edit" {
        text(&at["id"]).strip_prefix("agent-")
    } else {
        None
    };
    let mut checked = agents::checked(&known, id, values);
    if ctx.for_agent {
        checked.answer["saves"] = json!({"name":checked.changes.first().map(|change| &change["path"][1])});
    }
    checked.answer
}
async fn write(ctx: &Context, changes: Vec<Value>) -> Result<(), Refusal> {
    ctx.ask(Method::PATCH, "kuvo/config", Some(json!({"changes":changes}))).await?;
    Ok(())
}
pub async fn act(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Result<(), Refusal> {
    let known = facts(ctx).await?;
    let id = text(&at["id"]);
    let action = text(&action["id"]);
    if (id, action) == (agents::CLAUDE, agents::IMPORT) {
        let claude = ctx.ask(Method::GET, "kuvo/claude-code", None).await?;
        let changes: Vec<Value> = claude["agents"].as_array().into_iter().flatten().filter(|found| found["imported"] != true)
            .map(|found| json!({"path":found["path"],"value":found["settings"],"was":null})).collect();
        if changes.is_empty() {
            return Err(stale(read(ctx).await));
        }
        return write(ctx, changes).await;
    }
    let name = id.strip_prefix("agent-");
    if matches!((id, action), ("agents", agents::ADD) | ("none", agents::REVIEWER)) || action == "edit" && name.is_some() {
        let checked = agents::checked(&known, name, values);
        if checked.answer["ready"] != true {
            let words = checked.answer["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|f| f["tone"] == "warning")
                .and_then(|f| f["words"].as_str())
                .unwrap_or("Fill in what it needs first.");
            return Err(Refusal::json(
                StatusCode::BAD_REQUEST,
                json!({"message":words,"fields":checked.answer["fields"]}),
            ));
        }
        return write(ctx, checked.changes).await;
    }
    if action == "delete"
        && let Some(id) = name
    {
        let before = known.entry(id);
        if !before.is_object() || agents::built_in(id) {
            return Err(stale(read(ctx).await));
        }
        let changes = vec![json!({"path":["agents",id],"value":null,"was":before})];
        return write(ctx, changes).await;
    }
    Err(no_action())
}
