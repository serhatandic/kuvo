//! The tray follows the same snapshots as the Mac panel. Only reached computers
//! contribute counts. Keep every action paired with its original computer.
use super::{LocalSessions, visibility::Visibility};
use super::{Reach, read};
use futures_util::StreamExt;
use kuvo_tray::{Mark, Menu, Row, Target};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

const NAMED: usize = 10;

fn label(text: &str) -> String {
    let mut chars = text.chars().filter(|c| !c.is_control());
    let mut name: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        name.push('…');
    }
    name
}

fn finish(mark: Mark, tooltip: String, mut rows: Vec<Row>) -> Menu {
    rows.push(Row::Separator);
    rows.push(Row::Entry("Open Kuvo".into(), Target::App));
    Menu {
        mark,
        tooltip,
        rows,
    }
}

pub(super) fn reconnecting() -> Menu {
    let line = "Can’t reach Kuvo. Reconnecting…".to_owned();
    finish(Mark::Offline, line.clone(), vec![Row::Header(line)])
}

pub(super) fn snapshot(work: &read::Status200, now: u64) -> Menu {
    let mut questions = Vec::new();
    let mut tasks = Vec::new();
    let mut other = Vec::new();
    let mut working = 0;
    let mut waiting = 0;
    let mut incomplete = false;
    for computer in work.computers.iter().flatten() {
        let name = label(&computer.name);
        let note = match computer.reach {
            Reach::Away => Some(format!("{name} is away")),
            Reach::Connecting => Some(format!("Reaching {name}…")),
            Reach::Connected if computer.working.is_none() || computer.waiting.is_none() => {
                Some(format!("Can’t check all activity on {name}"))
            }
            Reach::Connected => None,
        };
        if let Some(line) = note {
            incomplete = true;
            other.push(Row::Header(line));
            if computer.reach != Reach::Connected {
                continue;
            }
        }
        let entry = |title: Option<&str>, id: &str| {
            let title = label(
                title
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Untitled session"),
            );
            Row::Entry(
                format!("{title}  ·  {name}"),
                Target::Session {
                    computer: computer.key.clone(),
                    session: id.to_owned(),
                },
            )
        };
        waiting += computer
            .waiting
            .as_ref()
            .and_then(|n| n.as_u64())
            .unwrap_or(0)
            .max(computer.asking.len() as u64);
        working += computer
            .working
            .as_ref()
            .and_then(|n| n.as_u64())
            .unwrap_or(0)
            .max(computer.sessions.len() as u64);
        for q in computer.asking.iter().take(NAMED - questions.len()) {
            questions.push(entry(q.title.as_deref().or(q.asks.as_deref()), &q.id));
        }
        for s in computer
            .sessions
            .iter()
            .filter(|s| s.waiting != Some(true) && !computer.asking.iter().any(|q| q.id == s.id))
            .take(NAMED - tasks.len())
        {
            tasks.push(entry(s.title.as_deref().or(s.bot.as_deref()), &s.id));
        }
    }
    let needs = waiting > 0
        || [
            &work.waiting.sessions,
            &work.waiting.bots,
            &work.waiting.queue,
        ]
        .iter()
        .any(|n| n.as_u64().unwrap_or(0) > 0);
    let mut rows = Vec::new();
    let group = |rows: &mut Vec<Row>, title: String, named: Vec<Row>, count: u64| {
        if !rows.is_empty() {
            rows.push(Row::Separator);
        }
        rows.push(Row::Header(title));
        let more = count.saturating_sub(named.len() as u64);
        rows.extend(named);
        if more > 0 {
            rows.push(Row::Header(format!("{more} more in Kuvo")));
        }
    };
    if needs {
        group(&mut rows, "Needs you".into(), questions, waiting);
        if work.waiting.bots.as_u64().unwrap_or(0) > 0 {
            rows.push(Row::Header("A bot needs you".into()));
        }
        if work.waiting.queue.as_u64().unwrap_or(0) > 0 {
            rows.push(Row::Header("Check the Work Queue".into()));
        }
    }
    if working > 0 {
        group(&mut rows, format!("{working} at work"), tasks, working);
    }
    let background = work.background.as_u64().unwrap_or(0);
    if background > 0 {
        rows.push(Row::Header(format!("{background} in the background")));
    }
    if rows.is_empty() && !incomplete {
        rows.push(Row::Header("Nothing at work on your computers".into()));
    }
    for account in work.rings.iter().take(5) {
        let Some(ring) = account
            .short
            .iter()
            .chain(&account.long)
            .filter(|r| {
                r.state.as_deref().is_none_or(|state| state == "fresh")
                    && r.fresh_until
                        .as_ref()
                        .and_then(|n| n.as_u64())
                        .is_none_or(|end| end > now)
            })
            .max_by(|a, b| {
                a.used
                    .as_f64()
                    .partial_cmp(&b.used.as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        else {
            continue;
        };
        let Some(used) = ring.used.as_f64() else {
            continue;
        };
        let mut line = format!(
            "{} · {:.0}% left",
            label(&account.title),
            (1. - used) * 100.
        );
        if let Some(at) = &ring.reset {
            line.push_str(&format!(" · Resets at {at}"));
        }
        other.push(Row::Header(line));
    }
    if !other.is_empty() && !rows.is_empty() {
        rows.push(Row::Separator);
    }
    rows.extend(other);
    let (mark, status) = if needs {
        (Mark::Waiting, "Needs you")
    } else if working + background > 0 {
        (Mark::Working, "Working")
    } else if incomplete {
        (Mark::Offline, "Can’t check all computers")
    } else {
        (Mark::Idle, "Nothing at work")
    };
    let mut tooltip = format!("Kuvo · {status}");
    if waiting > 0 {
        tooltip.push_str(&format!(" · {waiting} waiting"));
    }
    if working > 0 {
        tooltip.push_str(&format!(" · {working} at work"));
    }
    finish(mark, tooltip, rows)
}

fn launcher(home: &Path) -> Option<PathBuf> {
    let account = kuvo_os::platform::Account::current().ok()?;
    if home != account.home.join(".kuvo-code") {
        return None;
    }
    #[cfg(windows)]
    let app = kuvo_installed_app::App::of_this_account().ok()?;
    #[cfg(unix)]
    let app = kuvo_installed_app::App::in_home(&account.home);
    let path = app.launcher();
    path.is_file().then_some(path)
}

// The resident job allows launched applications to outlive it. Tokio reaps
// short-lived launchers too (when Kuvo is already open).
fn open(path: &Path, target: Target) -> std::io::Result<()> {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    use std::process::Stdio;
    let mut launch = tokio::process::Command::new(path);
    launch
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Target::Session { computer, session } = target {
        launch.arg(format!(
            "kuvo-code://open?computer={}&session={}",
            utf8_percent_encode(&computer, NON_ALPHANUMERIC),
            utf8_percent_encode(&session, NON_ALPHANUMERIC)
        ));
    }
    #[cfg(target_os = "linux")]
    if let Some(user) = kuvo_os::platform::effective_user_id() {
        launch.envs(kuvo_tray::display_environment(user));
    }
    launch.spawn()?;
    Ok(())
}

pub(super) fn start(
    home: &Path,
    visibility: Visibility,
    menu: Arc<super::Menu>,
    sessions: LocalSessions,
) -> Option<tokio::task::JoinHandle<()>> {
    use kuvo_os::platform::Platform;
    if !matches!(Platform::current(), Platform::Windows | Platform::Linux) {
        return None;
    }
    Some(attach(launcher(home)?, visibility, menu, sessions))
}

pub(super) fn attach(
    path: PathBuf,
    visibility: Visibility,
    menu: Arc<super::Menu>,
    sessions: LocalSessions,
) -> tokio::task::JoinHandle<()> {
    let (send, snapshots) = watch::channel(None);
    let (open_at, mut requests) = mpsc::channel(8);
    let Visibility {
        mut enabled,
        available,
    } = visibility;
    tokio::spawn(async move {
        let surface = kuvo_tray::run(snapshots, open_at, available);
        let feed = async {
            loop {
                if enabled.wait_for(|show| *show).await.is_err() {
                    break;
                }
                let cancel = CancellationToken::new();
                let _guard = cancel.clone().drop_guard();
                let visible = async {
                    loop {
                        send.send_replace(Some(reconnecting()));
                        if menu.engine.queue_items_ready().is_ok() {
                            let states = menu.clone().follow(sessions.clone(), cancel.clone());
                            tokio::pin!(states);
                            while let Some(work) = states.next().await {
                                send.send_replace(Some(snapshot(&work, super::told::now())));
                            }
                            send.send_replace(Some(reconnecting()));
                        }
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                };
                tokio::select! {
                    () = visible => break,
                    result = enabled.changed() => if result.is_err() {break;},
                }
                send.send_replace(None);
            }
        };
        let clicks = async {
            while let Some(target) = requests.recv().await {
                let path = path.clone();
                if let Ok(Err(error)) =
                    tokio::task::spawn_blocking(move || open(&path, target)).await
                {
                    eprintln!("Kuvo couldn’t open from the tray. {error}");
                }
            }
        };
        tokio::select! { () = surface => {}, () = feed => {}, () = clicks => {} }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_remote_question_precedes_local_work_and_opens_on_its_own_computer() {
        let mut work:read::Status200=serde_json::from_value(json!({
            "applies":false,"working":1,"sessions":[],"asking":[],
            "waiting":{"sessions":0,"bots":0,"queue":0},"background":0,"busy":true,
            "rings":[{"title":"Work account","service":"codex","short":{"used":0.28,"level":"calm","reset":"16:00","freshUntil":12}}],
            "computers":[
              {"key":"local","name":"Laptop","kind":"machine","here":true,"reach":"connected","working":1,"waiting":0,"sessions":[{"id":"ses_work","title":"Run tests"}],"asking":[],"rings":[]},
              {"key":"other","name":"Studio","kind":"mac","reach":"connected","working":0,"waiting":1,"sessions":[],"asking":[{"id":"ses_question","title":"Approve sign-in"}],"rings":[]},
              {"key":"away","name":"Workshop","kind":"machine","reach":"away","working":2,"waiting":1,"sessions":[],"asking":[{"id":"ses_old"}],"rings":[]}
            ]
        })).unwrap();
        let menu = snapshot(&work, 10);
        assert_eq!(menu.mark, Mark::Waiting);
        assert_eq!(
            menu.rows,
            vec![
                Row::Header("Needs you".into()),
                Row::Entry(
                    "Approve sign-in  ·  Studio".into(),
                    Target::Session {
                        computer: "other".into(),
                        session: "ses_question".into()
                    }
                ),
                Row::Separator,
                Row::Header("1 at work".into()),
                Row::Entry(
                    "Run tests  ·  Laptop".into(),
                    Target::Session {
                        computer: "local".into(),
                        session: "ses_work".into()
                    }
                ),
                Row::Separator,
                Row::Header("Workshop is away".into()),
                Row::Header("Work account · 72% left · Resets at 16:00".into()),
                Row::Separator,
                Row::Entry("Open Kuvo".into(), Target::App),
            ]
        );
        work.computers.as_mut().unwrap()[1].reach = Reach::Away;
        let menu = snapshot(&work, 12);
        assert_eq!(menu.mark, Mark::Working);
        assert_eq!(menu.rows.len(), 7);
        work.waiting.queue = 1.into();
        assert_eq!(snapshot(&work, 12).mark, Mark::Waiting);
    }
}
