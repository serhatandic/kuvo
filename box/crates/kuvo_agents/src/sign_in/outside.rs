//! Sign-ins made or ended outside Kuvo (`codex login` in a terminal, say): each agent's sign-in
//! follows the files it keeps it in. When one changes its sign-in is read again; only a different
//! answer counts (a renewed token is the same sign-in), and that one is said as Kuvo's own are.

use std::{sync::Arc, time::Duration};

use kuvo_os::{
    timer_fires::{self, Timer},
    watch::{FileSet, WatchHub},
};
use tokio::{sync::watch, task::JoinSet};

use crate::{account_check::AccountStatus, feed::Feed, roster::Entry, roster::Roster};

/// A sign-in writes several files: read it once they're written.
const SETTLE: Duration = Duration::from_millis(300);

/// Follows every account on `roster` until the agents stop.
pub(crate) async fn follow(
    run: std::path::PathBuf,
    mut roster: watch::Receiver<Arc<Roster>>,
    feed: Feed,
) {
    loop {
        let mut accounts = JoinSet::new();
        for entry in roster.borrow_and_update().all().iter().filter(|entry| !entry.account.pending_sign_in) {
            let files = entry.agent.sign_in_files();
            if !files.is_empty() {
                accounts.spawn(account(run.clone(), entry.clone(), files, feed.clone()));
            }
        }
        if roster.changed().await.is_err() {
            return;
        }
    }
}

/// What tells one sign-in from another.
#[derive(PartialEq)]
struct Seen {
    installed: bool,
    signed_in: bool,
    ended: bool,
    identity: Option<String>,
    label: Option<String>,
}

impl Seen {
    fn of(status: AccountStatus) -> Option<Self> {
        (!status.unchecked).then_some(Self {
            installed: status.installed,
            signed_in: status.signed_in,
            ended: status.ended,
            identity: status.identity,
            label: status.label,
        })
    }
}

async fn account(
    run: std::path::PathBuf,
    entry: Entry,
    files: Vec<std::path::PathBuf>,
    feed: Feed,
) {
    let mut watched = FileSet::new(WatchHub::default());
    watched.set_files(files);
    let provider = entry.account.provider();
    let mut written = entry.agent.credential_written();
    let initial = entry.status(false).await.ok();
    let codex_mark = || async {
        if provider.kind == crate::accounts::AgentKind::Codex {
            entry.agent.plan_sign_in().await.map(|sign_in| sign_in.mark)
        } else {
            None
        }
    };
    let mut mark = codex_mark().await;
    let mut seen = initial.and_then(Seen::of);
    loop {
        watched.changed().await;
        timer_fires::sleep(Timer::AgentSignInSettle, SETTLE).await;
        let revision = entry.agent.credential_written();
        let status = entry.status(true).await.ok();
        let Some(now) = status.clone().and_then(Seen::of) else {
            continue;
        };
        let current = codex_mark().await;
        let renewed = written != revision;
        written = revision;
        if seen.as_ref() == Some(&now) && mark == current {
            // The identity needn't change after a refusal, and the cached
            // status may already have been read again by another conversation.
            if renewed && now.signed_in && !now.ended {
                feed.sign_in_read();
            }
            continue;
        }
        // Only a confirmed new sign-in, never a changed plan label or token refresh.
        let connected = now.signed_in && !now.ended && seen.as_ref().is_some_and(|old| {
            !old.signed_in || old.ended || matches!((&old.identity, &now.identity), (Some(a), Some(b)) if a != b)
        });
        if connected {
            kuvo_store::plan_refusal::set(&run, &provider.to_string(), false);
            crate::turn_facts::provider_changed(provider.kind, true);
        } else if seen.as_ref().is_some_and(|old| old.signed_in && !old.ended)
            && (!now.signed_in || now.ended)
        {
            crate::turn_facts::provider_changed(provider.kind, false);
        }
        mark = current;
        seen = Some(now);
        entry.credentials_changed().await;
        if let Err(error) = entry.agent.sign_in_changed().await {
            eprintln!(
                "Kuvo could not move {} to its new sign-in: {error}",
                entry.account.provider()
            );
        }
        feed.account_changed(&provider);
    }
}
