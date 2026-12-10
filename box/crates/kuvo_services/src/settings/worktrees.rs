//! Worktree and project settings are projections of the owner routes.
use super::pages::said;
use super::*;
use kuvo_protocol::settings_pages::worktrees;
use std::path::{Path, PathBuf};
const TITLE: &str = "Worktrees";

async fn read_inner(ctx: &Context) -> Result<Value, Refusal> {
    let (config, work, listed) = tokio::join!(
        ctx.ask(Method::GET, "kuvo/config", None),
        ctx.ask(Method::GET, "kuvo/work/settings", None),
        ctx.ask(Method::GET, "kuvo/worktrees", None)
    );
    let (config, work, listed) = (config?, work?, listed?);
    for name in ["box/work.json", "box/worktrees.json", "box/projects.json"] {
        if let Some(problem) =
            crate::config::read_settings_file(&ctx.settings.home.join(name)).problem()
        {
            return Err(refused(StatusCode::CONFLICT, problem));
        }
    }
    let chosen = config["worktree"].get("directory");
    let query = chosen
        .and_then(Value::as_str)
        .map(|s| {
            format!(
                "?directory={}",
                percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC)
            )
        })
        .unwrap_or_default();
    let where_ = ctx
        .ask(Method::GET, &format!("kuvo/worktrees/where{query}"), None)
        .await?;
    let records: Value = std::fs::read(ctx.settings.home.join("box/worktrees.json"))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default();
    let default = where_["default"].as_str().unwrap_or_default();
    Ok(stamped(worktrees::page(&worktrees::Read {
        config: &config,
        work: &work,
        places: &where_,
        listed: &listed,
        records: &records,
        default_shown: crate::config::shown_root(Path::new(default)),
        expand: &expand,
    })))
}
fn expand(path: &str) -> String {
    if path == "~" || path.starts_with("~/") {
        use kuvo_os::platform::{Account, Environment, Platform};
        let env: Environment = std::env::vars_os().collect();
        if let Ok(home) = Account::current().and_then(|a| a.home_folder(Platform::current(), &env))
        {
            return home
                .join(path.trim_start_matches('~').trim_start_matches('/'))
                .to_string_lossy()
                .into_owned();
        }
    }
    path.into()
}
pub async fn read(ctx: &Context) -> Value {
    match read_inner(ctx).await {
        Ok(p) => p,
        Err(e) => unread(
            "worktrees",
            TITLE,
            said(e, "This computer's settings couldn't be read.").await,
        ),
    }
}
pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let text = value.as_str().unwrap_or_default().trim();
    if at["id"] == "projects-folder" {
        ctx.ask(Method::PATCH,"kuvo/work/settings",Some(json!({"projectsFolder":if text.is_empty(){Value::Null}else{json!(text)},"was":{"projectsFolder":at["value"].as_str().filter(|s|!s.is_empty())}}))).await?;
        return Ok(());
    }
    if at["id"] != "worktrees-folder" {
        return Err(bad("That isn't something to change."));
    }
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    if config["worktree"]["directory"].as_str().unwrap_or_default() != at["value"] {
        return Err(stale(read(ctx).await));
    }
    let folder = if text.is_empty() {
        Value::Null
    } else {
        let path = PathBuf::from(expand(text));
        if !path.is_absolute() {
            return Err(bad("Give a full path to the folder."));
        }
        let mut normal = PathBuf::new();
        for part in path.components() {
            match part {
                std::path::Component::ParentDir => {
                    if normal.parent().is_some() {
                        normal.pop();
                    }
                }
                std::path::Component::CurDir => {}
                other => normal.push(other.as_os_str()),
            }
        }
        json!(normal)
    };
    ctx.ask(Method::PATCH,"kuvo/config",Some(json!({"changes":[{"path":["worktree","directory"],"value":folder,"was":config["worktree"]["directory"]}]}))).await?;
    Ok(())
}
pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
    if at["id"] == "unused-worktrees" && action["id"] == "remove-unused" {
        // (As read: one changed since is left as it is.)
        for tree in at["value"].as_array().into_iter().flatten() {
            match ctx.ask(Method::POST, "kuvo/worktrees/remove", Some(json!({"path": tree["path"], "was": tree["was"]}))).await {
                Ok(_) => {}
                Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
                Err(refusal) => return Err(refusal),
            }
        }
        return Ok(());
    }
    if action["id"] != "remove" {
        return Err(no_action());
    }
    // A row ID is a route segment, not a path. Keep the canonical path guard
    // unchanged and carry the checkout's full native path in the opaque ID.
    let path = at["id"].as_str().and_then(worktrees::tree_path).ok_or_else(no_action)?;
    ctx.ask(
        Method::POST,
        "kuvo/worktrees/remove",
        Some(json!({"path":path,"was":at["value"]})),
    )
    .await?;
    Ok(())
}
