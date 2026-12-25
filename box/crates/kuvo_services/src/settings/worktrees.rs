//! Where new worktrees and new projects go: projections of the owner routes.
use super::pages::{said, settings_damaged};
use super::*;
use kuvo_protocol::settings_pages::{storage, worktrees};
use std::path::{Path, PathBuf};

fn readable(ctx: &Context, files: &[&str]) -> Result<(), Refusal> {
    match files.iter().find_map(|name| crate::config::read_settings_file(&ctx.settings.home.join(name)).problem().map(|words| words.to_string())) {
        Some(problem) => Err(refused(StatusCode::CONFLICT, problem)),
        None => Ok(()),
    }
}

/// Where new worktrees go, for Storage's page.
pub async fn place(ctx: &Context) -> Result<storage::Place, Refusal> {
    let config = match ctx.ask(Method::GET, "kuvo/config", None).await {
        Ok(config) => config,
        Err(refusal) => return Err(match settings_damaged(ctx).await {
            Some(card) => refused(StatusCode::CONFLICT, format!("{}.", card["rows"][0]["title"].as_str().unwrap_or_default())),
            None => refusal,
        }),
    };
    readable(ctx, &["box/projects.json"])?;
    let chosen = config["worktree"].get("directory");
    let folder = chosen.and_then(Value::as_str).unwrap_or_default();
    let query = if folder.is_empty() { String::new() } else { format!("?directory={}", percent_encoding::utf8_percent_encode(folder, percent_encoding::NON_ALPHANUMERIC)) };
    let places = ctx.ask(Method::GET, &format!("kuvo/worktrees/where{query}"), None).await?;
    let shown = if folder.is_empty() { places["default"].as_str().unwrap_or_default().to_owned() } else { expand(folder) };
    let text = config.get("worktree").is_none_or(Value::is_object) && chosen.is_none_or(Value::is_string);
    Ok(storage::Place {
        chosen: folder.to_owned(),
        shown: crate::config::shown_root(Path::new(&shown)),
        why: (!text).then(|| "This folder is set in the settings file as something other than text. Change it there.".to_owned()),
        problem: storage::place_problem(&places),
    })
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
async fn projects(ctx: &Context) -> Result<Value, Refusal> {
    let work = ctx.ask(Method::GET, "kuvo/work/settings", None).await?;
    if let Err(error) = kuvo_store::settings_store::read(&ctx.settings.home, kuvo_store::settings_store::WORK) {
        eprintln!("Kuvo could not read where new projects go: {error}");
        return Err(refused(StatusCode::CONFLICT, "Where new projects go can’t be read on this computer, so Kuvo leaves it alone."));
    }
    Ok(stamped(worktrees::page(&work)))
}

pub async fn read(ctx: &Context) -> Value {
    match projects(ctx).await {
        Ok(page) => page,
        Err(refusal) => unread("worktrees", worktrees::TITLE, said(refusal, "This computer’s settings couldn’t be read.").await),
    }
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    if at["id"] != "projects-folder" {
        return Err(bad("That isn't something to change."));
    }
    let text = value.as_str().unwrap_or_default().trim();
    let folder = if text.is_empty() { Value::Null } else { json!(text) };
    let was = at["value"].as_str().filter(|was| !was.is_empty());
    ctx.ask(Method::PATCH, "kuvo/work/settings", Some(json!({"projectsFolder": folder, "was": {"projectsFolder": was}}))).await?;
    Ok(())
}

/// Has new worktrees go in another folder.
pub async fn change_place(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let text = value.as_str().unwrap_or_default().trim();
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    if config["worktree"]["directory"].as_str().unwrap_or_default() != at["value"] {
        return Err(stale(super::storage::read(ctx).await));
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
