//! Storage: what's free, what can go to make room, and where new worktrees go. Reading it never
//! waits for a disk walk, nor for what Git has to look up.
use super::pages::{computer_title, said};
use super::*;
use super::sizes::Sizes;
use crate::browser::downloads::Inventory;
use crate::git::{Stands, almost_full};
use kuvo_protocol::settings_pages::storage::{self, AGES, WORTH_A_ROW, WORTH_NAMING};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Instant,
};

const DAY_MS: u64 = 86_400_000;
const UNREAD: &str = "The sessions here couldn’t be read.";
/// How long the page says what putting away came to.
const JUST_NOW: Duration = Duration::from_secs(600);
/// A worktree without a size has everything measured again, at most this often.
const MEASURE_AGAIN_MS: i64 = 300_000;

fn encoded(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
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

/// How long a session (`each` of `kuvo/sessions/deletes`, its side chats counted in) hasn't been
/// used, as the longest of the page's ages. None: it isn't one to delete.
fn unused_days(read: &Value) -> Option<u64> {
    let used = read["used"].as_u64()?;
    let idle = read["was"]["running"] == false && read["pinned"] == false;
    AGES.iter().rev().map(|(days, _)| *days).find(|days| idle && used < before(*days))
}

/// The sessions here not used for each of the ages, with what deleting them takes, all from one
/// reading: each as it was then, with its side chats and its own warning (`was`). It's part of the
/// row's revision and is sent as it's here, so what's deleted is only ever what was shown.
async fn old_ones(ctx: &Context) -> Result<Vec<storage::Old>, Refusal> {
    let list = ctx.ask(Method::GET, "kuvo/sessions/list", None).await?;
    let ids = old_sessions(&list, before(AGES[0].0));
    let deletes = |ids: Vec<String>, each: bool| async move {
        match ctx.ask(Method::POST, "kuvo/sessions/deletes", Some(json!({"sessions": ids, "each": each}))).await {
            Ok(asks) => Ok(asks),
            // (None of them is here now.)
            Err(refusal) if refusal.status() == StatusCode::NOT_FOUND => Ok(Value::Null),
            Err(refusal) => Err(refusal),
        }
    };
    let read = if ids.is_empty() { Value::Null } else { deletes(ids, true).await? };
    let each: Vec<(u64, Value)> = read["each"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, read)| {
            let days = unused_days(read)?;
            Some((days, json!({"id": id, "days": days, "was": read["was"]})))
        })
        .collect();
    let mut ages = Vec::new();
    for (days, _) in AGES {
        let each: Vec<Value> = each.iter().filter(|(unused, _)| *unused >= days).map(|(_, each)| each.clone()).collect();
        let ids = each.iter().filter_map(|each| each["id"].as_str().map(str::to_owned)).collect::<Vec<_>>();
        let asks = if ids.is_empty() { Value::Null } else { deletes(ids, false).await? };
        ages.push(storage::Old { days, each, bytes: None, message: asks["message"].as_str().unwrap_or_default().to_owned() });
    }
    Ok(ages)
}

type OldOnes = Result<Vec<storage::Old>, String>;

/// The old sessions, looked up behind the page: Git is asked what goes with them.
#[derive(Default)]
pub(super) struct Lookup {
    state: std::sync::Mutex<Looked>,
    pub(super) changed: watch::Sender<()>,
}

#[derive(Default)]
struct Looked {
    looking: bool,
    /// Something changed since it was begun.
    again: bool,
    last: Option<(Instant, OldOnes)>,
}

impl Lookup {
    fn state(&self) -> std::sync::MutexGuard<'_, Looked> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The last ones found, and looks again where that's a while ago. None: not found yet.
    fn read(&self, ctx: &Context) -> Option<OldOnes> {
        let mut state = self.state();
        let fresh = !state.again && state.last.as_ref().is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(9));
        if !fresh && !state.looking && let Ok(permit) = kuvo_os::rental::inspect() {
            state.looking = true;
            state.again = false;
            let mut ctx = ctx.clone();
            ctx.parts = None;
            ctx.cancel = CancellationToken::new();
            tokio::spawn(async move {
                let _permit = permit;
                let found = match old_ones(&ctx).await {
                    Ok(old) => Ok(old),
                    Err(refusal) => Err(said(refusal, UNREAD).await),
                };
                let lookup = &ctx.settings.old_sessions;
                let mut state = lookup.state();
                state.looking = false;
                state.last = Some((Instant::now(), found));
                drop(state);
                lookup.changed.send_replace(());
            });
        }
        state.last.as_ref().map(|(_, found)| found.clone())
    }

    /// These aren't here any more.
    fn gone(&self, ids: &BTreeSet<&str>) {
        let mut state = self.state();
        state.again = true;
        if let Some((_, Ok(ages))) = &mut state.last {
            for age in ages {
                age.each.retain(|each| !each["id"].as_str().is_some_and(|id| ids.contains(id)));
            }
        }
    }
}

/// Worktrees by how they stand, with their sizes as last measured, and what putting away is at.
fn trees(ctx: &Context, sizes: Option<&Sizes>) -> Result<(storage::Trees, Option<storage::Room>), Refusal> {
    let worktrees = &ctx.settings.worktrees;
    let (seen, ready) = worktrees.for_storage(&ctx.settings.sessions.catalog()).map_err(|error| refused(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
    // (Read after them: one gone meanwhile isn't among those left.)
    let (job, asked) = (worktrees.job(), worktrees.asked());
    let named = |path: &Path| path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    let title = |path: &Path| {
        let tree = seen.iter().find(|tree| tree.root == path);
        tree.map_or_else(|| named(path), |tree| tree.title.clone().unwrap_or_else(|| tree.branch.clone()))
    };
    let now = kuvo_store::now_ms().max(0) as u64;
    let trees = seen.iter().map(|tree| storage::Tree {
        path: tree.root.to_string_lossy().into_owned(),
        title: tree.title.clone().unwrap_or_else(|| tree.branch.clone()),
        project: named(&tree.project),
        bytes: sizes.and_then(|sizes| sizes.tree(&tree.root)),
        stands: if asked.contains(&tree.root) { storage::Stands::Going } else {
            match &tree.stands {
                Stands::Done => storage::Stands::Done,
                Stands::Lately => storage::Stands::Lately(tree.used.map(|used| now.saturating_sub(used) / 60_000)),
                Stands::AtWork => storage::Stands::AtWork,
                Stands::Stays(why) => storage::Stands::Stays(why.clone()),
            }
        },
    }).collect();
    let shown = job.going || job.ended.is_some_and(|at| at.elapsed() < JUST_NOW);
    let room = shown.then(|| storage::Room {
        going: job.going,
        of: job.of,
        done: job.done,
        bytes: job.bytes,
        stayed: job.stayed.iter().map(|(path, why)| (title(path), why.clone())).collect(),
    });
    let alone = worktrees.alone().map_err(|error| refused(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
    let alone = alone.into_iter().map(|tree| storage::Alone {
        path: tree.root.to_string_lossy().into_owned(),
        branch: tree.branch,
        project: named(&tree.project),
        bytes: tree.bytes,
        hours: tree.left.as_secs() / 3600,
    }).collect();
    Ok((storage::Trees { trees, ready, alone }, room))
}

/// (A developer's build lets the whole-program tests keep small files.)
fn worth_a_row() -> u64 {
    let given = cfg!(debug_assertions).then(|| std::env::var("KUVO_TEST_WORTH_A_ROW").ok()?.parse().ok());
    given.flatten().unwrap_or(WORTH_A_ROW)
}

/// What's large and the person's own to clear, the largest first.
fn yours(ctx: &Context, sizes: &Sizes) -> Vec<storage::Yours> {
    let home = &ctx.settings.home;
    // (The app on the computer itself shows each one's folder; elsewhere it's only named.)
    let here = super::advanced::from_here(ctx);
    let opens = |path: PathBuf| if here { super::advanced::address(&path) } else { None };
    let bots = sizes.bots.iter().filter_map(|(id, bytes)| {
        let folder = home.join("bots").join(id);
        let bot: Value = kuvo_store::files::text_of(&folder.join("bot.json")).and_then(|text| serde_json::from_str(&text).ok())?;
        Some(storage::Yours { id: format!("bot-{id}"), title: format!("{}’s files", bot["name"].as_str()?), icon: "bot", bytes: *bytes, opens: opens(folder.join(super::sizes::BOT_FILES)) })
    });
    let unknown = sizes.unknown.iter().map(|(name, bytes)| storage::Yours {
        id: format!("folder-{}", encoded(name)),
        title: format!("“{name}”, a folder Kuvo didn’t make"),
        icon: "folder",
        bytes: *bytes,
        opens: opens(home.join(name)),
    });
    let mut yours: Vec<_> = bots.chain(unknown).filter(|yours| yours.bytes >= WORTH_NAMING).collect();
    yours.sort_by_key(|yours| std::cmp::Reverse(yours.bytes));
    yours
}

/// The disk Kuvo's own folder is on, now.
pub(super) fn disk(ctx: &Context) -> Option<storage::Disk> {
    let space = kuvo_os::files::disk_space(&ctx.settings.home).ok()?;
    Some(storage::Disk { free: space.available, total: space.total, almost_full: space.available < almost_full(&space) })
}

/// What the worktrees you're done with take, where all of them were measured.
pub(super) async fn done_with(ctx: &Context) -> Option<u64> {
    let sizes = super::sizes::kept(&ctx.settings.home)?;
    let (trees, _) = trees(ctx, Some(&sizes)).ok()?;
    if !trees.ready { return None; }
    trees.trees.iter().filter(|tree| tree.stands == storage::Stands::Done).map(|tree| tree.bytes).sum()
}

pub async fn read(ctx: &Context) -> Value {
    // (A search reads the sizes last measured, and starts no measuring.)
    let (sizes, mut measuring, problem) = if ctx.searching { (super::sizes::kept(&ctx.settings.home), false, None) } else { ctx.settings.measurement.read(&ctx.settings.home, false) };
    let (computer, kept, trees, place) = tokio::join!(
        computer_title(ctx),
        async { if ctx.searching { None } else { ctx.detail("kuvo/artifacts/storage").await } },
        // (A search doesn't read through every session, or every worktree.)
        async { if ctx.searching { None } else { Some(trees(ctx, sizes.as_ref())) } },
        ctx.deferred("worktrees-folder", |ctx| async move {
            Ok(json!(super::worktrees::place(&ctx).await?))
        })
    );
    let (trees, room) = match trees {
        None => (None, None),
        Some(Ok((trees, room))) => (Some(Ok(trees)), room),
        Some(Err(refusal)) => (Some(Err(said(refusal, "The worktrees here couldn’t be read.").await)), None),
    };
    // (One came since: what's here is measured again, not guessed.)
    if let (Some(Ok(trees)), Some(sizes)) = (&trees, &sizes)
        && !measuring
        && kuvo_store::now_ms() - sizes.at > MEASURE_AGAIN_MS
        && trees.trees.iter().any(|tree| tree.bytes.is_none())
    {
        measuring = ctx.settings.measurement.read(&ctx.settings.home, true).1;
    }
    let mut old = if ctx.searching { None } else { ctx.settings.old_sessions.read(ctx) };
    if let Some(Ok(ages)) = &mut old {
        for age in ages {
            age.bytes = age.each.iter().try_fold(0u64, |sum, each| Some(sum + sizes.as_ref()?.session(&ctx.settings.home, each["id"].as_str()?)?));
        }
    }
    let older_most = kept.as_ref().and_then(|kept| kept.as_ref().ok()).and_then(|kept| kept["budget"].as_u64()).unwrap_or_default();
    let older = match kept {
        None => None,
        Some(Ok(kept)) => Some(Ok(kept["older"].as_u64().unwrap_or(0))),
        Some(Err(why)) => Some(Err(why)),
    };
    let disk = disk(ctx);
    stamped(storage::page(&storage::Read {
        computer,
        disk,
        yours: sizes.as_ref().map(|sizes| yours(ctx, sizes)).unwrap_or_default(),
        worth_a_row: worth_a_row(),
        measured: sizes.map(|sizes| storage::Measured {
            kuvo: sizes.now(),
            minutes_ago: (kuvo_store::now_ms().saturating_sub(sizes.at).max(0) / 60_000) as u64,
        }),
        measuring,
        problem,
        room,
        trees,
        old,
        older,
        older_most,
        downloads: (!ctx.searching).then(|| Inventory::read(&ctx.settings.home)
            .map(|files| files.summary())
            .map_err(|e| format!("Kuvo couldn’t check downloads. {e}"))),
        place: place.map(|read| read.and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()))),
    }))
}

/// Deletes each session as it was shown (`id`, and `was` with its warning as read), and puts those
/// gone in `gone`: one used, restored, at work or with other words to say since is left, never
/// approved anew from how it is now.
async fn delete_sessions<'a>(ctx: &Context, states: &[&'a Value], gone: &mut BTreeSet<&'a str>) -> Result<(), Refusal> {
    for each in states {
        let id = each["id"].as_str().ok_or_else(no_action)?;
        match ctx.ask(Method::DELETE, &format!("kuvo/sessions/{}", encoded(id)), Some(json!({"was": each["was"]}))).await {
            Ok(_) => { gone.insert(id); }
            Err(refusal) if refusal.status() == StatusCode::NOT_FOUND => { gone.insert(id); }
            Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
            Err(refusal) => return Err(refusal),
        }
    }
    Ok(())
}

pub async fn change(ctx: &Context, at: &Value, given: &Value) -> Result<(), Refusal> {
    if at["id"] != "worktrees-folder" {
        return Err(bad("That isn't something to change."));
    }
    super::worktrees::change_place(ctx, at, &given["value"]).await
}

/// Puts away the worktrees picked, or all that are done with. What can't go stays, and the page
/// says why: whether one may is looked at again as its turn comes.
async fn put_away(ctx: &Context, at: &Value, values: &Value) -> Result<(), Refusal> {
    let picked: Option<BTreeSet<PathBuf>> = if at["id"] == "worktrees-in-use" {
        let ids = values["trees"].as_array().filter(|ids| !ids.is_empty()).ok_or_else(|| bad("Pick the worktrees to put away."))?;
        let items = at["pick"]["items"].as_array().ok_or_else(no_action)?;
        Some(ids.iter().map(|id| {
            let item = items.iter().find(|item| item["id"] == *id).ok_or_else(no_action)?;
            if let Some(why) = item["can"]["why"].as_str() {
                return Err(refused(StatusCode::FORBIDDEN, why));
            }
            id.as_str().and_then(storage::tree_path).map(PathBuf::from).ok_or_else(no_action)
        }).collect::<Result<_, _>>()?)
    } else {
        None
    };
    let listed: BTreeSet<PathBuf> = at["value"].as_array().into_iter().flatten().filter_map(|id| id.as_str().and_then(storage::tree_path).map(PathBuf::from)).collect();
    let worktrees = &ctx.settings.worktrees;
    let (seen, _) = worktrees.seen(&crate::git::worktrees::auto::merged(&ctx.settings.sessions.catalog())).await.map_err(|error| refused(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
    let asked = seen
        .into_iter()
        .filter(|tree| match &picked {
            Some(picked) => picked.contains(&tree.root) && matches!(tree.stands, Stands::Done | Stands::Lately),
            // (Those its row stood for: one done with since isn't what was asked about.)
            None => tree.stands == Stands::Done && listed.contains(&tree.root),
        })
        // (One picked goes whenever it was used: only being in use keeps it.)
        .map(|tree| (tree.root, if picked.is_some() { None } else { tree.unused }))
        .collect();
    let settings = ctx.settings.clone();
    worktrees.make_room(asked, move || {
        settings.measurement.read(&settings.home, true);
    });
    Ok(())
}

/// The folders of the worktrees picked in a row's list.
fn picked_trees(values: &Value, none: &'static str) -> Result<BTreeSet<PathBuf>, Refusal> {
    let ids = values["trees"].as_array().filter(|ids| !ids.is_empty()).ok_or_else(|| bad(none))?;
    ids.iter().map(|id| id.as_str().and_then(storage::tree_path).map(PathBuf::from).ok_or_else(no_action)).collect()
}

/// Puts back the worktrees picked among those of deleted sessions. One that can't come back keeps
/// no other from it, and the first of them says why.
async fn put_back(ctx: &Context, values: &Value) -> Result<(), Refusal> {
    let picked = picked_trees(values, "Pick the worktrees to put back.")?;
    let worktrees = &ctx.settings.worktrees;
    let alone = worktrees.alone().map_err(|error| refused(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
    let mut failed = None;
    for tree in alone.iter().filter(|tree| picked.contains(&tree.root)) {
        if let Err(refusal) = worktrees.put_back(&tree.root).await {
            failed.get_or_insert(refusal);
        }
    }
    failed.map_or(Ok(()), Err)
}

pub async fn act(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Result<(), Refusal> {
    let (row, action) = (at["id"].as_str().unwrap_or_default(), action["id"].as_str().unwrap_or_default());
    match (row, action) {
        ("worktrees-done" | "worktrees-in-use", "put-away") => return put_away(ctx, at, values).await,
        ("worktrees-alone", "put-back") => put_back(ctx, values).await?,
        ("older-copies", "clear") => {
            ctx.ask(Method::POST, "kuvo/artifacts/storage/clear", Some(json!({"was":at["value"]}))).await?;
        }
        ("old-sessions", "delete") => {
            let days = values["days"].as_str().and_then(|days| days.parse::<u64>().ok()).filter(|days| AGES.iter().any(|(each, _)| each == days)).ok_or_else(|| bad("Pick one of its choices."))?;
            let shown: Vec<&Value> = at["value"].as_array().into_iter().flatten().filter(|each| each["days"].as_u64().is_some_and(|unused| unused >= days)).collect();
            let mut gone = BTreeSet::new();
            let deleted = delete_sessions(ctx, &shown, &mut gone).await;
            ctx.settings.old_sessions.gone(&gone);
            deleted?;
        }
        ("deleted-downloads", "undo") | ("browser-downloads", "delete") => {
            let undo = action == "undo";
            let home = ctx.settings.home.clone();
            let revision = at["value"].clone();
            tokio::task::spawn_blocking(move || {
                let failed = |e| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Kuvo couldn’t delete the downloads. {e}"));
                if undo {
                    return crate::browser::downloads::recovery::undo(&home, revision.as_str().unwrap_or_default())
                        .map_err(|e| refused(StatusCode::CONFLICT, format!("Kuvo couldn’t restore the downloads. {e}")));
                }
                let files = Inventory::read(&home).map_err(failed)?;
                if revision != files.summary().revision {
                    return Err(refused(StatusCode::CONFLICT, CHANGED_SINCE));
                }
                files.delete(&home).map_err(failed)
            }).await.map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "Kuvo couldn’t delete the downloads."))??;
        }
        _ => return Err(no_action()),
    }
    ctx.settings.measurement.read(&ctx.settings.home, true);
    Ok(())
}

#[cfg(test)]
mod reading_tests {
    use super::*;

    /// No session at work is among those not used for long, its turn or what it left running.
    #[test]
    fn sessions_at_work_are_never_deleted_for_their_age() {
        let list = json!({
            "sessions": {
                "ses_idle": {"updated": 1, "archived": true},
                "ses_turn": {"updated": 1, "running": true, "atWork": true},
                "ses_helpers": {"updated": 1, "atWork": true},
                "ses_pinned": {"updated": 1, "pinned": true},
                "ses_bot": {"updated": 1, "bot": "bot_a"},
            },
        });
        assert_eq!(old_sessions(&list, before(30)), ["ses_idle"]);
    }

    /// A side chat goes with its session, so what it did keeps that one too, and it never goes by
    /// itself.
    #[test]
    fn a_session_whose_side_chat_was_used_stays() {
        let side = |of: &str, updated: u64| json!({"kind": "hidden", "sideOf": of, "updated": updated});
        let mut list = json!({
            "sessions": {
                "ses_idle": {"updated": 1}, "ses_idle_side": side("ses_idle", 1),
                "ses_used": {"updated": 1}, "ses_used_side": side("ses_used", 10),
                "ses_unknown": {"updated": 1}, "ses_unknown_side": {"sideOf": "ses_unknown"},
                "ses_working": {"updated": 1}, "ses_working_side": side("ses_working", 1),
            },
        });
        list["sessions"]["ses_working_side"]["running"] = json!(true);
        assert_eq!(old_sessions(&list, 10), ["ses_idle"]);
        assert_eq!(old_sessions(&list, 11), ["ses_idle", "ses_used"]);
    }

    /// The list can be a moment behind: how each was read for the question decides, and for which
    /// ages it goes.
    #[test]
    fn each_goes_by_the_longest_age_it_wasnt_used_for() {
        let read = |days_ago: u64| json!({"was": {"running": false}, "used": before(days_ago) - 1000, "pinned": false});
        assert_eq!([29, 30, 89, 90, 400].map(|days| unused_days(&read(days))), [None, Some(30), Some(30), Some(90), Some(365)]);
        let with = |key: &str, value: Value| {
            let mut read = read(40);
            read[key] = value;
            unused_days(&read)
        };
        assert_eq!(with("pinned", json!(true)), None);
        assert_eq!(with("used", Value::Null), None);
        assert_eq!(with("was", json!({"running": true})), None);
    }

    /// Deleting them goes by the form's revision: another session in the list since it was opened
    /// is another form, so the dialog counts again before anything goes.
    #[test]
    fn the_dialog_is_for_the_sessions_it_counted() {
        let revision = |ids: &[&str]| {
            let each = ids.iter().map(|id| json!({"id": id, "days": 30, "was": {"updated": 1}})).collect();
            let page = stamped(storage::page(&storage::Read {
                computer: "This Mac".into(),
                disk: None,
                measured: None,
                measuring: false,
                problem: None,
                room: None,
                trees: None,
                old: Some(Ok(vec![storage::Old { days: 30, each, ..Default::default() }])),
                older: None,
                older_most: 0,
                downloads: None,
                yours: Vec::new(),
                worth_a_row: storage::WORTH_A_ROW,
                place: Some(Ok(storage::Place::default())),
            }));
            let row = super::super::kit::find_row(&page, "old-sessions").unwrap();
            super::super::kit::revision(row, Some(&row["actions"][0])).clone()
        };
        assert_eq!(revision(&["ses_a", "ses_b"]), revision(&["ses_a", "ses_b"]));
        assert_ne!(revision(&["ses_a", "ses_b"]), revision(&["ses_a", "ses_c"]));
    }
}
