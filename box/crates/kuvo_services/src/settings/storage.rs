//! Artifact storage rows use the same store's budget and deletion guards.
use super::pages::{computer_title, said};
use super::*;
use super::sizes::Sizes;
use kuvo_protocol::settings_pages::storage::{self, AGE, AGES};
use kuvo_protocol::settings_pages::worktrees;
use kuvo_store::files;

fn encoded(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// Where the age Clean Up's old sessions go by is kept.
const CLEAN_UP: &str = "box/clean-up.json";
const DAY_MS: u64 = 86_400_000;

fn age(ctx: &Context) -> u64 {
    files::text_of(&ctx.settings.home.join(CLEAN_UP))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|kept| kept["days"].as_u64())
        .filter(|days| AGES.iter().any(|(each, _)| each == days))
        .unwrap_or(AGE)
}

/// The sessions here not used in `days`, from their list as read, each as it was (`id`, `was`):
/// never a pinned one, a bot's, a subagent (it goes with its session) or one at work.
fn old_sessions(list: &Value, days: u64) -> Vec<Value> {
    let before = kuvo_store::now_ms().max(0) as u64 - days * DAY_MS;
    let mut old = Vec::new();
    for (id, facts) in list["sessions"].as_object().into_iter().flatten() {
        let updated = facts["updated"].as_u64().unwrap_or(u64::MAX);
        let keeps = ["pinned", "running", "bot", "parent"].iter().any(|kept| facts.get(*kept).is_some_and(|value| !value.is_null() && value != &json!(false)));
        if keeps || updated >= before {
            continue;
        }
        old.push(json!({"id": id, "was": {"updated": facts["updated"], "archived": facts["archived"] == true}}));
    }
    old.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    old
}

/// The archived sessions here, from their list as read (as the sidebar's Archived groups them),
/// each as it was, and what they keep of their own as last measured.
fn archived_sessions(ctx: &Context, list: &Value, sizes: Option<&Sizes>) -> Result<storage::Archived, String> {
    if list["pending"].as_array().is_some_and(|pending| !pending.is_empty()) {
        return Err("Some sessions can’t be read right now. Try again in a moment.".into());
    }
    let mut sessions = Vec::new();
    let mut bytes = Some(0u64);
    for group in list["archivedGroups"].as_array().into_iter().flatten() {
        for id in group["sessions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            sessions.push(json!({"id": id, "was": {"updated": list["sessions"][id]["updated"], "archived": true}}));
            bytes = bytes.zip(sizes.and_then(|sizes| sizes.session(&ctx.settings.home, id))).map(|(sum, each)| sum + each);
        }
    }
    sessions.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(storage::Archived { sessions, bytes })
}

/// Sessions' own worktrees as Clean Up weighs them: what's in each without measuring it again,
/// with its size as last measured.
async fn trees(ctx: &Context, sizes: Option<&Sizes>) -> Result<storage::Trees, Refusal> {
    let listed = ctx.ask(Method::GET, "kuvo/worktrees?sizes=0", None).await?;
    let records: Value = files::text_of(&ctx.settings.home.join("box/worktrees.json")).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let trees = listed["worktrees"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tree| storage::Tree {
            removal: worktrees::removal(tree, &records),
            bytes: sizes.zip(tree["path"].as_str()).and_then(|(sizes, path)| sizes.tree(std::path::Path::new(path))),
            safe: worktrees::safe(tree),
        })
        .collect();
    Ok(storage::Trees { trees, ready: listed["worktrees"].is_array() })
}

pub async fn read(ctx: &Context) -> Value {
    // Snapshot measurement standing first; it never waits for a disk walk.
    // (A search reads the sizes last measured, and starts no measuring.)
    let (sizes, measuring, problem) = if ctx.searching { (super::sizes::kept(&ctx.settings.home), false, None) } else { ctx.settings.measurement.read(&ctx.settings.home, false) };
    // (Never measured, a search has no meter to find: it isn't measuring.)
    let unmeasured = ctx.searching && sizes.is_none();
    let days = age(ctx);
    let (computer, kept, list, trees) = tokio::join!(
        computer_title(ctx),
        ctx.ask(Method::GET, "kuvo/artifacts/storage", None),
        // (A search doesn't read through every session, or every worktree.)
        async { if ctx.searching { None } else { Some(ctx.ask(Method::GET, "kuvo/sessions/list", None).await) } },
        async { if ctx.searching { None } else { Some(trees(ctx, sizes.as_ref()).await) } }
    );
    let (old, archived) = match list {
        None => (None, None),
        Some(Ok(list)) => (Some(Ok(old_sessions(&list, days))), Some(archived_sessions(ctx, &list, sizes.as_ref()))),
        Some(Err(e)) => {
            let words = said(e, "The sessions here couldn’t be read.").await;
            (Some(Err(words.clone())), Some(Err(words)))
        }
    };
    let trees = match trees {
        None => None,
        Some(Ok(trees)) => Some(Ok(trees)),
        Some(Err(e)) => Some(Err(said(e, "The worktrees here couldn’t be read.").await)),
    };
    // (The app on this Mac shows each folder in Finder; elsewhere it's only named.)
    let finder = kuvo_os::platform::ON_MAC && super::advanced::from_here(ctx);
    let folder = |path: &std::path::Path, bytes: Option<u64>| storage::Folder {
        shown: crate::config::shown_root(path),
        bytes,
        opens: if finder { super::advanced::address(path) } else { None },
    };
    let home = folder(&ctx.settings.home, sizes.as_ref().map(|s| s.home));
    let outside = match &sizes {
        Some(sizes) => sizes.outside.iter().map(|each| (each.trees, folder(&each.path, Some(each.bytes)))).collect(),
        // (Not measured yet, the folders already known are named, with no size.)
        None if !ctx.searching => super::sizes::outside_folders(&ctx.settings.home).into_iter().map(|(path, n)| (n, folder(&path, None))).collect(),
        None => Vec::new(),
    };
    let measured = sizes.map(|s| storage::Measured {
        minutes_ago: Some((kuvo_store::now_ms().saturating_sub(s.at).max(0) / 60_000) as u64),
        total: s.total,
        parts: s.parts.into_iter().map(|p| storage::Part { id: p.id, title: p.title, bytes: p.bytes, folders: p.folders.into_iter().map(|f| (f.title, f.bytes)).collect() }).collect(),
    });
    let made = match kept {
        Ok(kept) => Ok(storage::Made {
            copies: kept["copies"].as_u64().unwrap_or(0),
            budget: kept["budget"].as_u64().unwrap_or(0),
            older: kept["older"].as_u64().unwrap_or(0),
            low: (kept["low"] == true).then(|| kept["floor"].as_u64().unwrap_or(0)),
        }),
        Err(e) => Err(said(e, "Outputs couldn’t be read.").await),
    };
    let logs = super::sizes::log_files(&ctx.settings.home).iter().map(|(_, bytes)| bytes).sum();
    stamped(storage::page(&storage::Read {
        computer,
        measured,
        measuring,
        problem,
        unmeasured,
        home,
        outside,
        made,
        days,
        old,
        trees,
        archived,
        logs,
        library_limit: crate::library::store::IMAGE_STORE_LIMIT,
    }))
}

/// Deletes each session as it was read (`id`, `was`): one used or changed since is left.
async fn delete_sessions(ctx: &Context, states: &Value) -> Result<(), Refusal> {
    for each in states.as_array().into_iter().flatten() {
        let id = each["id"].as_str().ok_or_else(no_action)?;
        let menu = ctx.ask(Method::GET, &format!("kuvo/sessions/{}/actions", encoded(id)), None).await?;
        let mut was = each["was"].clone();
        if let Some(confirm) = menu["actions"].as_array().into_iter().flatten().find(|action| action["id"] == "delete").and_then(|action| action.get("confirm")) {
            was["confirm"] = confirm.clone();
        }
        match ctx.ask(Method::DELETE, &format!("kuvo/sessions/{}", encoded(id)), Some(json!({"was": was}))).await {
            Ok(_) => {}
            Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
            Err(refusal) => return Err(refusal),
        }
    }
    Ok(())
}

pub async fn change(ctx: &Context, at: &Value, given: &Value) -> Result<(), Refusal> {
    if at["id"] == "older-than" {
        let days = given["value"].as_str().and_then(|days| days.parse::<u64>().ok()).filter(|days| AGES.iter().any(|(each, _)| each == days)).ok_or_else(|| bad("Pick one of its choices."))?;
        return files::write_secret(&ctx.settings.home.join(CLEAN_UP), json!({"days": days}).to_string().as_bytes())
            .map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn't be saved: {e}")));
    }
    if at["id"] != "older-budget" {
        return Err(bad("That isn't something to change."));
    }
    let mut body = json!({"budget":given["value"].as_f64().unwrap_or_default().floor(),"was":at["value"],"wasOlder":at["confirmBelow"]["value"]});
    if let Some(confirmed) = given.get("confirmed") {
        body["confirmed"] = confirmed.clone();
    }
    ctx.ask(Method::POST, "kuvo/artifacts/storage", Some(body))
        .await?;
    Ok(())
}
pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
    if at["id"] == "used" && action["id"] == "refresh" {
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if at["id"] == "logs" && action["id"] == "delete" {
        super::sizes::delete_logs(&ctx.settings.home).map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("They couldn't all be deleted: {e}")))?;
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if (at["id"] == "old-sessions" && action["id"] == "clean-up") || (at["id"] == "archived-sessions" && action["id"] == "delete-archived") {
        // (As read: one used since, or changed meanwhile, is left.)
        delete_sessions(ctx, &at["value"]).await?;
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if at["id"] == "worktrees-safe" && action["id"] == "remove-safe" {
        // (As read: one changed since, or with a session at work again, is left.)
        for tree in at["value"].as_array().into_iter().flatten() {
            match ctx.ask(Method::POST, "kuvo/worktrees/remove", Some(json!({"path": tree["path"], "was": tree["was"]}))).await {
                Ok(_) => {}
                Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
                Err(refusal) => return Err(refusal),
            }
        }
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if at["id"] == "older-copies" && action["id"] == "clear" {
        ctx.ask(
            Method::POST,
            "kuvo/artifacts/storage/clear",
            Some(json!({"was":at["value"]})),
        )
        .await?;
        return Ok(());
    }
    Err(no_action())
}
#[cfg(test)]
mod reading_tests {
    use super::*;
    #[test]
    fn an_unmeasured_size_is_not_zero() {
        let meter = row(storage::unmeasured_meter());
        assert_eq!(meter["busy"], "Measuring…");
        assert!(meter.get("value").is_none());
        assert!(meter.get("parts").is_none());
    }
}
