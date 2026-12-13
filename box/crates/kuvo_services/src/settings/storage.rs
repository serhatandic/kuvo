//! Artifact storage rows use the same store's budget and deletion guards.
use super::pages::{computer_title, said};
use super::*;
use super::sizes::Sizes;
use crate::browser::downloads::Inventory;
use kuvo_protocol::settings_pages::storage::{self, AGE, AGES};
use kuvo_protocol::settings_pages::worktrees;
use kuvo_store::files;

fn encoded(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// Where the age Clean Up's old sessions go by is kept.
const CLEAN_UP: &str = "box/clean-up.json";
const DAY_MS: u64 = 86_400_000;
const UNREAD: &str = "The sessions here couldn’t be read.";

fn age(ctx: &Context) -> u64 {
    files::text_of(&ctx.settings.home.join(CLEAN_UP))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|kept| kept["days"].as_u64())
        .filter(|days| AGES.iter().any(|(each, _)| each == days))
        .unwrap_or(AGE)
}

/// Whether anything of a session goes on (its turn, or what it left running): Clean Up leaves it.
fn at_work(facts: &Value) -> bool {
    facts["running"] == true || facts["atWork"] == true
}

/// What a session has to have been last used before, for `days`.
fn before(days: u64) -> u64 {
    kuvo_store::now_ms().max(0) as u64 - days * DAY_MS
}

/// A session a side chat is kept beside, which it goes with.
fn side_of(facts: &Value) -> Option<&str> {
    facts["sideOf"].as_str().filter(|main| !main.is_empty())
}

/// The sessions with a side chat `keeps` is true of.
fn kept_by_side<'a>(list: &'a Value, keeps: impl Fn(&Value) -> bool) -> std::collections::BTreeSet<&'a str> {
    list["sessions"].as_object().into_iter().flatten().filter(|(_, facts)| keeps(facts)).filter_map(|(_, facts)| side_of(facts)).collect()
}

/// The sessions here not used before `before`, from their list as read: never a pinned one, a
/// bot's, a subagent or a side chat (they go with their session), or one at work. What its side
/// chats did counts as its own.
fn old_sessions(list: &Value, before: u64) -> Vec<String> {
    let used = |facts: &Value| at_work(facts) || facts["updated"].as_u64().is_none_or(|at| at >= before);
    let kept = kept_by_side(list, used);
    let mut old: Vec<String> = list["sessions"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, facts)| {
            let keeps = ["pinned", "bot", "parent"].iter().any(|kept| facts.get(*kept).is_some_and(|value| !value.is_null() && value != &json!(false)));
            !keeps && side_of(facts).is_none() && !used(facts)
        })
        .map(|(id, _)| id.clone())
        .filter(|id| !kept.contains(id.as_str()))
        .collect();
    old.sort();
    old
}

/// The archived sessions here, from their list as read (as the sidebar's Archived groups them):
/// never one at work, or with a side chat at work, nor a side chat by itself.
fn archived_sessions(list: &Value) -> Vec<String> {
    let kept = kept_by_side(list, at_work);
    let mut archived: Vec<String> = list["archivedGroups"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["sessions"].as_array().into_iter().flatten().filter_map(Value::as_str))
        .filter(|id| !at_work(&list["sessions"][*id]) && side_of(&list["sessions"][*id]).is_none() && !kept.contains(id))
        .map(str::to_owned)
        .collect();
    archived.sort();
    archived
}

/// Whether an archived session is still one to delete, from how it was read for that (`each` of
/// `kuvo/sessions/deletes`, its side chats counted in).
fn still_archived(now: &Value) -> bool {
    now["was"]["archived"] == true && now["was"]["running"] == false
}

/// As `still_archived`, for one not used before `before`.
fn still_old(now: &Value, before: u64) -> bool {
    now["was"]["running"] == false && now["pinned"] == false && now["used"].as_u64().is_some_and(|at| at < before)
}

/// What deleting the sessions `ids` takes with it, read once: the question for all of them, and
/// each as it was then, with its side chats and its own warning (`was`). Both are part of the row's
/// revision, and `was` is sent as it's here: what's deleted is only ever what was shown. One no
/// longer to delete once read (`still`; the list can be a moment behind) is left out, and the rest
/// are asked about anew, so the question is never about more than goes.
async fn deleting(ctx: &Context, mut ids: Vec<String>, still: impl Fn(&Value) -> bool) -> Result<storage::Sessions, Refusal> {
    while !ids.is_empty() {
        let asks = match ctx.ask(Method::POST, "kuvo/sessions/deletes", Some(json!({"sessions": ids, "each": true}))).await {
            Ok(asks) => asks,
            // (None of them is here now.)
            Err(refusal) if refusal.status() == StatusCode::NOT_FOUND => break,
            Err(refusal) => return Err(refusal),
        };
        ids.retain(|id| asks["each"].get(id).is_some());
        let read = ids.len();
        ids.retain(|id| still(&asks["each"][id]));
        if ids.len() == read {
            let each = ids.iter().map(|id| json!({"id": id, "was": asks["each"][id]["was"]})).collect();
            return Ok(storage::Sessions { each, asks: json!({"title": asks["title"], "message": asks["message"], "label": asks["label"]}) });
        }
    }
    Ok(storage::Sessions::default())
}

/// The archived sessions, with what they keep of their own as last measured.
async fn archived(ctx: &Context, list: &Value, sizes: Option<&Sizes>) -> Result<storage::Archived, Refusal> {
    if list["pending"].as_array().is_some_and(|pending| !pending.is_empty()) {
        return Err(refused(StatusCode::SERVICE_UNAVAILABLE, "Some sessions can’t be read right now. Try again in a moment."));
    }
    let sessions = deleting(ctx, archived_sessions(list), still_archived).await?;
    let bytes = sessions.each.iter().try_fold(0u64, |sum, each| Some(sum + sizes?.session(&ctx.settings.home, each["id"].as_str()?)?));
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
        Some(Ok(list)) => {
            let before = before(days);
            let (old, archived) = tokio::join!(deleting(ctx, old_sessions(&list, before), |now| still_old(now, before)), archived(ctx, &list, sizes.as_ref()));
            let old = match old {
                Ok(old) => Ok(old),
                Err(e) => Err(said(e, UNREAD).await),
            };
            let archived = match archived {
                Ok(archived) => Ok(archived),
                Err(e) => Err(said(e, UNREAD).await),
            };
            (Some(old), Some(archived))
        }
        Some(Err(e)) => {
            let words = said(e, UNREAD).await;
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
        downloads: (!ctx.searching).then(|| Inventory::read(&ctx.settings.home)
            .map(|files| files.summary())
            .map_err(|e| format!("Kuvo couldn’t check downloads. {e}"))),
        library_limit: crate::library::store::IMAGE_STORE_LIMIT,
    }))
}

/// Deletes each session as it was shown (`id`, and `was` with its warning as read): one used,
/// restored, at work or with other words to say since is left, never approved anew from how it is now.
async fn delete_sessions(ctx: &Context, states: &Value) -> Result<(), Refusal> {
    for each in states.as_array().into_iter().flatten() {
        let id = each["id"].as_str().ok_or_else(no_action)?;
        match ctx.ask(Method::DELETE, &format!("kuvo/sessions/{}", encoded(id)), Some(json!({"was": each["was"]}))).await {
            Ok(_) => {}
            Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
            Err(refusal) => return Err(refusal),
        }
    }
    Ok(())
}

/// What removing a worktree safe to remove sends: as it was read, and nothing in it thrown away
/// (`discard`), so git refuses one with anything new in it, however late that came.
fn safe_removal(tree: &Value) -> Value {
    json!({"path": tree["path"], "was": tree["was"], "discard": false})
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
    let undo = at["id"] == "deleted-downloads" && action["id"] == "undo";
    if undo || (at["id"] == "browser-downloads" && action["id"] == "delete") {
        let home = ctx.settings.home.clone();
        let revision = at["value"].clone();
        tokio::task::spawn_blocking(move || {
            let failed = |e| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Kuvo couldn’t clean up downloads. {e}"));
            if undo {
                return crate::browser::downloads::recovery::undo(&home, revision.as_str().unwrap_or_default())
                    .map_err(|e| refused(StatusCode::CONFLICT, format!("Kuvo couldn’t restore downloads. {e}")));
            }
            let files = Inventory::read(&home).map_err(failed)?;
            if revision != files.summary().revision {
                return Err(refused(StatusCode::CONFLICT, CHANGED_SINCE));
            }
            files.delete(&home).map_err(failed)
        }).await.map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "Kuvo couldn’t clean up downloads."))??;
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
        // (As read: one changed since, or with a session at work again, is left; one that couldn't
        // be removed is said once the others are.)
        let mut failed = None;
        for tree in at["value"].as_array().into_iter().flatten() {
            match ctx.ask(Method::POST, "kuvo/worktrees/remove", Some(safe_removal(tree))).await {
                Ok(_) => {}
                Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
                Err(refusal) => failed = failed.or(Some(refusal)),
            }
        }
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return failed.map_or(Ok(()), Err);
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

    /// Clean Up's sessions never have one at work among them, its turn or what it left running.
    #[test]
    fn sessions_at_work_are_never_cleaned_up() {
        let list = json!({
            "sessions": {
                "ses_idle": {"updated": 1, "archived": true},
                "ses_turn": {"updated": 1, "archived": true, "running": true, "atWork": true},
                "ses_helpers": {"updated": 1, "archived": true, "atWork": true},
                "ses_pinned": {"updated": 1, "pinned": true},
            },
            "archivedGroups": [{"sessions": ["ses_turn", "ses_idle", "ses_helpers"]}],
        });
        assert_eq!(archived_sessions(&list), ["ses_idle"]);
        assert_eq!(old_sessions(&list, before(AGE)), ["ses_idle"]);
    }

    /// A side chat goes with its session, so what it did keeps that one too, and it never goes by
    /// itself.
    #[test]
    fn a_session_whose_side_chat_was_used_is_never_cleaned_up() {
        let side = |of: &str, updated: u64| json!({"kind": "hidden", "sideOf": of, "updated": updated});
        let mut list = json!({
            "sessions": {
                "ses_idle": {"updated": 1, "archived": true}, "ses_idle_side": side("ses_idle", 1),
                "ses_used": {"updated": 1, "archived": true}, "ses_used_side": side("ses_used", 10),
                "ses_unknown": {"updated": 1, "archived": true}, "ses_unknown_side": {"sideOf": "ses_unknown"},
                "ses_working": {"updated": 1, "archived": true}, "ses_working_side": side("ses_working", 1),
            },
            "archivedGroups": [{"sessions": ["ses_idle", "ses_idle_side", "ses_used", "ses_unknown", "ses_working"]}],
        });
        list["sessions"]["ses_working_side"]["running"] = json!(true);
        assert_eq!(old_sessions(&list, 10), ["ses_idle"]);
        assert_eq!(old_sessions(&list, 11), ["ses_idle", "ses_used"]);
        // (Deleting the archived ones isn't by age.)
        assert_eq!(archived_sessions(&list), ["ses_idle", "ses_unknown", "ses_used"]);
    }

    /// The list can be a moment behind: how each was read for the question decides.
    #[test]
    fn one_no_longer_to_delete_is_left_out_of_the_question() {
        let read = |archived: bool, running: bool, used: Option<u64>| json!({"was": {"archived": archived, "running": running}, "used": used, "pinned": false});
        assert!(still_archived(&read(true, false, None)));
        assert!(!still_archived(&read(false, false, Some(1))));
        assert!(!still_archived(&read(true, true, Some(1))));
        assert!(still_old(&read(false, false, Some(9)), 10));
        assert!(!still_old(&read(false, false, Some(10)), 10));
        assert!(!still_old(&read(false, false, None), 10));
        assert!(!still_old(&read(false, true, Some(1)), 10));
        assert!(!still_old(&json!({"was": {"running": false}, "used": 1, "pinned": true}), 10));
    }

    #[test]
    fn a_safe_removal_throws_nothing_away() {
        let was = json!({"uncommitted": false, "ahead": 0});
        assert_eq!(safe_removal(&json!({"path": "/trees/a", "was": was})), json!({"path": "/trees/a", "was": was, "discard": false}));
    }

    #[test]
    fn an_unmeasured_size_is_not_zero() {
        let meter = row(storage::unmeasured_meter());
        assert_eq!(meter["busy"], "Measuring…");
        assert!(meter.get("value").is_none());
        assert!(meter.get("parts").is_none());
    }
}
