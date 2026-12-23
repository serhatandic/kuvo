//! A tab is an ordered collection of independently read Settings sections.
use super::*;
use futures_util::future::join_all;

const WAIT: Duration = Duration::from_millis(1500);

async fn parts<'a>(
    reads: impl IntoIterator<Item = (Section, impl Future<Output = Value> + 'a)>,
) -> Vec<Value> {
    join_all(reads.into_iter().map(|(section, read)| async move {
        match tokio::time::timeout(WAIT, read).await {
            Ok(page) => page,
            Err(_) => {
                let title = kuvo_protocol::settings_pages::sections::described(section.id())
                    .map_or(section.id(), |described| described.title);
                let mut card = group(
                    "timed-out",
                    vec![json!({
                        "id":"timed-out","title":"Couldn't read in time","kind":"status",
                        "line":"This part took too long to answer. Try again.","tone":"warning"
                    })],
                );
                card["title"] = json!(title);
                let mut result = page(section.id(), title, vec![card]);
                result["timedOut"] = json!(true);
                result
            }
        }
    }))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_tab_reads_independent_sections_side_by_side() {
        let started = tokio::time::Instant::now();
        let read = |name, ms| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            page(name, name, vec![])
        };
        let answer = parts([
            (Section::Git, read("git", 1000)),
            (Section::Worktrees, read("worktrees", 1200)),
        ])
        .await;
        assert_eq!(started.elapsed(), Duration::from_millis(1200));
        assert_eq!(
            answer
                .iter()
                .map(|section| section["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["git", "worktrees"]
        );
        assert!(
            answer
                .iter()
                .all(|section| section.get("timedOut").is_none())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_tab_waits_for_whole_answer_but_not_for_a_timed_out_part() {
        let start = tokio::time::Instant::now();
        let read = |section, delay| async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            page(section, section, vec![])
        };
        let answer = parts([
            (Section::Git, read("git", 900)),
            (Section::Worktrees, read("worktrees", 5000)),
        ])
        .await;
        assert_eq!(start.elapsed(), WAIT);
        assert_eq!(answer[0]["id"], "git");
        assert_eq!(answer[1]["id"], "worktrees");
        assert_eq!(answer[1]["timedOut"], true);
        assert_eq!(answer[1]["groups"][0]["title"], "New Projects");
    }
}

use std::future::Future;

const TABS: &[(&str, &[Section])] = &[
    ("overview", &[Section::Computer]),
    ("accounts", &[Section::Accounts, Section::Usage]),
    (
        "agents",
        &[
            Section::Models,
            Section::NewSessions,
            Section::Conversations,
            Section::Agents,
        ],
    ),
    ("permissions", &[Section::Permissions]),
    ("projects", &[Section::Git, Section::Worktrees]),
    ("browser", &[Section::Browser]),
    ("vault", &[Section::Vault]),
    ("storage", &[Section::Storage]),
    ("advanced", &[Section::Advanced]),
];

fn tab(id: &str) -> Result<&'static (&'static str, &'static [Section]), Refusal> {
    TABS.iter()
        .find(|(name, _)| *name == id)
        .ok_or_else(|| missing("This computer has no settings tab by that name."))
}

async fn read(ctx: &Context, (id, sections): &(&str, &[Section])) -> Value {
    let sections = parts(sections.iter().copied().map(|section| {
        let mut scoped = ctx.clone();
        // Only these projections have an explicit slot for independent route refusals.
        // Others time out as a whole rather than interpreting a refused read as empty data.
        scoped.tab_read = matches!(
            section,
            Section::Computer
                | Section::Accounts
                | Section::Usage
                | Section::Models
                | Section::Permissions
                | Section::Storage
        );
        scoped.whole_tab = true;
        scoped.cancel = ctx.cancel.child_token();
        (section, async move {
            let _cancel = scoped.cancel.clone().drop_guard();
            let mut page = scoped.read(section).await;
            action_revisions(&mut page);
            page
        })
    }))
    .await;
    json!({"id":id,"sections":sections,"retryAfter":if *id == "accounts" {2000} else {10000}})
}

pub(super) fn register(routes: &mut Registry, settings: Arc<Settings>) {
    let state = settings.clone();
    routes.register::<get_kuvo_settings_tabs_tab::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(state.clone(), &call);
        async move {
            let tab = tab(&decoded(call.param("tab")))?;
            Ok(typed(read(&ctx, tab).await))
        }
    });
    routes.register::<get_kuvo_settings_tabs_tab_events::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(settings.clone(), &call);
        async move {
            let tab = tab(&decoded(call.param("tab")))?;
            let mut changed = ctx.settings.changed.subscribe();
            let mut agent = matches!(tab.0, "accounts" | "agents").then(|| ctx.settings.agent_feed.as_ref().map(|feed| feed.subscribe())).flatten();
            let mut merges = matches!(tab.0, "storage" | "overview").then(|| ctx.settings.worktrees.merges.changed.subscribe());
            let mut old = (tab.0 == "storage").then(|| ctx.settings.old_sessions.changed.subscribe());
            let mut room = (tab.0 == "storage").then(|| ctx.settings.worktrees.job_changes());
            let mut sizes = (tab.0 == "storage").then(|| ctx.settings.measurement.changes());
            let mut setup = matches!(tab.0, "accounts" | "overview" | "vault").then(|| ctx.settings.setup.clone());
            let mut peer = matches!(tab.0, "overview" | "vault").then(|| ctx.settings.peers.clone());
            let mut sessions = (tab.0 == "storage").then(|| ctx.settings.sessions.clone());
            let mut engine = matches!(tab.0, "overview" | "agents").then(|| ctx.settings.engine.states());
            let mut vault = (tab.0 == "vault").then(|| ctx.settings.vault.changes());
            let mut asks = (tab.0 == "vault").then(|| ctx.settings.vault.session_waiting());
            let mut files: Vec<_> = tab.1.iter().map(|section| {
                let mut files = FileSet::new(ctx.settings.watches.clone());
                ctx.settings.watch_files(*section, &mut files);
                files
            }).collect();
            Ok(RouteReply::ndjson::<200>(async_stream::stream! {
                let mut previous = None;
                loop {
                    for (files, section) in files.iter_mut().zip(tab.1) {
                        ctx.settings.watch_files(*section, files);
                    }
                    let answer = read(&ctx, tab).await;
                    let words = words_change_in(&answer, kuvo_store::now_ms());
                    if previous.as_ref() != Some(&answer) {
                        let line = serde_json::from_value(answer.clone()).map_err(io::Error::other).and_then(JsonLine::new);
                        previous = Some(answer);
                        yield line;
                    }
                    // Recover missed external events and parts which timed out; only while followed.
                    let interval = Duration::from_secs(if tab.0 == "accounts" { 2 } else { 10 });
                    let interval = words.map_or(interval, |words| interval.min(words));
                    tokio::select! {
                        _ = ctx.cancel.cancelled() => break,
                        result = changed.changed() => if result.is_err() { break; },
                        _ = agent_events(&mut agent) => {},
                        _ = watched(&mut merges) => {},
                        _ = watched(&mut old) => {},
                        _ = watched(&mut room) => {},
                        _ = watched(&mut sizes) => {},
                        result = async { match &mut setup { Some(s) => s.changed().await, None => std::future::pending().await } } => if !result { setup = None; },
                        result = async { match &mut peer { Some(p) => p.changed().await.is_ok(), None => std::future::pending().await } } => if !result { peer = None; },
                        _ = watched(&mut engine) => {},
                        _ = watched(&mut vault) => {},
                        _ = watched(&mut asks) => {},
                        result = async { match &mut sessions { Some(s) => s.changed_beyond_moments().await, None => std::future::pending().await } } => if !result { sessions = None; },
                        _ = async {
                            let mut watchers = futures_util::stream::FuturesUnordered::new();
                            for files in &mut files { watchers.push(files.changed()); }
                            use futures_util::StreamExt;
                            watchers.next().await;
                        } => {},
                        _ = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::SettingsFollow, interval) => {},
                    }
                }
            }))
        }
    });
}
