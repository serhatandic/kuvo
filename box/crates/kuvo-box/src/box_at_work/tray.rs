//! The tray follows the same snapshots as the Mac panel. Only reached computers
//! contribute counts. Keep every action paired with its original computer.
use super::{LocalSessions, visibility::Visibility};
use super::{Reach, read};
use futures_util::StreamExt;
use kuvo_installed_app::App;
use kuvo_tray::{Mark, Menu, Question, Row, Target};
use kuvo_work::wakes::Scheduled;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

const NAMED: usize = 10;
/// How long the app has to close as Kuvo is quit, before Kuvo stops without it.
const CLOSES_WITHIN: Duration = Duration::from_secs(10);
/// How long a stop that was asked for has to end this process, before the tray is back.
const STOPS_WITHIN: Duration = Duration::from_secs(30);

fn label(text: &str) -> String {
    let mut chars = text.chars().filter(|c| !c.is_control());
    let mut name: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        name.push('…');
    }
    name
}

/// Every menu ends with Open Kuvo and Quit Kuvo. `stops`: what quitting stops here, in words; with
/// nothing, it quits at once.
fn finish(mark: Mark, tooltip: String, mut rows: Vec<Row>, mut stops: Vec<String>) -> Menu {
    rows.push(Row::Separator);
    rows.push(Row::Entry("Open Kuvo".into(), Target::App));
    let quit = "Quit Kuvo".to_owned();
    rows.push(if stops.is_empty() {
        Row::Entry(quit, Target::Quit)
    } else {
        stops.push("Kuvo stops now, and starts again when you open it.".into());
        let question = Question {
            title: "Quit Kuvo?".into(),
            lines: stops,
            button: "Quit Anyway".into(),
        };
        Row::Ask(quit, question, Target::Quit)
    });
    Menu {
        mark,
        tooltip,
        rows,
    }
}

pub(super) fn reconnecting() -> Menu {
    let line = "Can’t reach Kuvo. Reconnecting…".to_owned();
    finish(
        Mark::Offline,
        line.clone(),
        vec![Row::Header(line)],
        vec!["Kuvo may be at work.".into()],
    )
}

/// What stops on this computer as Kuvo is quit. The others go on.
fn stops(work: &read::Status200, scheduled: Option<usize>) -> Vec<String> {
    let mut lines = Vec::new();
    match work.working.as_u64().unwrap_or(0) {
        0 => {}
        1 => lines.push("A session is at work on this computer.".into()),
        n => lines.push(format!("{n} sessions are at work on this computer.")),
    }
    match work.background.as_u64().unwrap_or(0) {
        0 => {}
        1 => lines.push("A session has work going in the background.".into()),
        n => lines.push(format!("{n} sessions have work going in the background.")),
    }
    match scheduled {
        Some(0) => {}
        Some(1) => lines.push("A scheduled wake-up waits until Kuvo is open again.".into()),
        None => lines.push("Scheduled wake-ups wait until Kuvo is open again.".into()),
        Some(n) => lines.push(format!("{n} scheduled wake-ups wait until Kuvo is open again.")),
    }
    lines
}

/// `scheduled`: the wake-ups and watches that wait on this computer, where that could be read.
pub(super) fn snapshot(work: &read::Status200, now: u64, scheduled: Option<usize>) -> Menu {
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
    finish(mark, tooltip, rows, stops(work, scheduled))
}

/// The desktop app of this account, where it's installed: on Windows and Linux, beside its own Kuvo.
pub(super) fn installed(home: &Path) -> Option<App> {
    use kuvo_os::platform::Platform;
    if !matches!(Platform::current(), Platform::Windows | Platform::Linux) {
        return None;
    }
    let account = kuvo_os::platform::Account::current().ok()?;
    if home != account.home.join(".kuvo-code") {
        return None;
    }
    #[cfg(windows)]
    let app = App::of_this_account().ok()?;
    #[cfg(unix)]
    let app = App::in_home(&account.home);
    app.launcher().is_file().then_some(app)
}

/// Quit Kuvo: closes the app, then stops Kuvo here as Stop in a Mac's menu bar does. Asked for, not
/// waited for: the process this runs in is stopped with the rest.
fn quit(home: &Path) -> std::io::Result<()> {
    match installed(home).map(|app| app.close(CLOSES_WITHIN)) {
        Some(Ok(false)) => eprintln!("Kuvo’s window was still open as Kuvo was quit."),
        Some(Err(error)) => eprintln!("Closing Kuvo’s window as Kuvo is quit: {error}"),
        Some(Ok(true)) | None => {}
    }
    kuvo_keeper::pause::pause(&kuvo_store::home::Home::new(home.to_owned())?)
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
    Some(attach(installed(home)?.launcher(), visibility, menu, sessions))
}

pub(super) fn attach(
    path: PathBuf,
    visibility: Visibility,
    menu: Arc<super::Menu>,
    sessions: LocalSessions,
) -> tokio::task::JoinHandle<()> {
    let (send, snapshots) = watch::channel(None);
    let (open_at, mut requests) = mpsc::channel(8);
    let (quitting, mut leaves) = watch::channel(false);
    let home = menu.home.clone();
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
                if leaves.wait_for(|quitting| !*quitting).await.is_err() {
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
                            let mut wakes = Scheduled::new(&menu.home);
                            let mut scheduled = wakes.count();
                            let mut shown = None;
                            loop {
                                tokio::select! {
                                    work = states.next() => match work {
                                        Some(work) => shown = Some(work),
                                        None => break,
                                    },
                                    () = wakes.changed() => scheduled = wakes.count(),
                                }
                                if let Some(work) = &shown {
                                    send.send_replace(Some(snapshot(work, super::told::now(), scheduled)));
                                }
                            }
                            send.send_replace(Some(reconnecting()));
                        }
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                };
                tokio::select! {
                    () = visible => break,
                    result = enabled.changed() => if result.is_err() {break;},
                    result = leaves.changed() => if result.is_err() {break;},
                }
                send.send_replace(None);
            }
        };
        let clicks = async {
            while let Some(target) = requests.recv().await {
                if target == Target::Quit {
                    // (The icon goes at once, and is back only where Kuvo didn't stop.)
                    quitting.send_replace(true);
                    let home = home.clone();
                    match tokio::task::spawn_blocking(move || quit(&home)).await {
                        Ok(Ok(())) => tokio::time::sleep(STOPS_WITHIN).await,
                        Ok(Err(error)) => eprintln!("Kuvo couldn’t be quit from the tray. {error}"),
                        Err(error) => eprintln!("Kuvo couldn’t be quit from the tray. {error}"),
                    }
                    quitting.send_replace(false);
                    continue;
                }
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
        let menu = snapshot(&work, 10, Some(0));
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
                Row::Ask(
                    "Quit Kuvo".into(),
                    Question {
                        title: "Quit Kuvo?".into(),
                        lines: vec![
                            "A session is at work on this computer.".into(),
                            "Kuvo stops now, and starts again when you open it.".into(),
                        ],
                        button: "Quit Anyway".into(),
                    },
                    Target::Quit
                ),
            ]
        );
        work.computers.as_mut().unwrap()[1].reach = Reach::Away;
        let menu = snapshot(&work, 12, Some(0));
        assert_eq!(menu.mark, Mark::Working);
        assert_eq!(menu.rows.len(), 8);
        work.waiting.queue = 1.into();
        assert_eq!(snapshot(&work, 12, Some(0)).mark, Mark::Waiting);
    }

    /// Only what stops on this computer is asked about, and with nothing here it quits at once.
    #[test]
    fn quitting_asks_first_only_while_something_here_would_stop() {
        let quit = |working: u64, background: u64, scheduled: usize| {
            let work: read::Status200 = serde_json::from_value(json!({
                "applies":false,"working":working,"sessions":[],"asking":[],
                "waiting":{"sessions":0,"bots":0,"queue":0},"background":background,"busy":false,"rings":[],
                "computers":[
                  {"key":"local","name":"Laptop","kind":"machine","here":true,"reach":"connected","working":working,"waiting":0,"sessions":[],"asking":[],"rings":[]},
                  {"key":"other","name":"Studio","kind":"mac","reach":"connected","working":3,"waiting":0,"sessions":[],"asking":[],"rings":[]}
                ]
            }))
            .unwrap();
            snapshot(&work, 10, Some(scheduled)).rows.pop().unwrap()
        };
        let asked = |row: Row| match row {
            Row::Ask(label, question, Target::Quit) if label == "Quit Kuvo" => question.lines,
            row => panic!("{row:?}"),
        };
        assert_eq!(quit(0, 0, 0), Row::Entry("Quit Kuvo".into(), Target::Quit), "work on another computer goes on");
        assert_eq!(asked(quit(2, 0, 0))[0], "2 sessions are at work on this computer.");
        assert_eq!(asked(quit(0, 1, 0))[0], "A session has work going in the background.");
        assert_eq!(asked(quit(0, 0, 1)), ["A scheduled wake-up waits until Kuvo is open again.", "Kuvo stops now, and starts again when you open it."]);
        assert_eq!(asked(quit(1, 2, 3)).len(), 4);
        // (What's at work isn't known while Kuvo can't be reached.)
        assert_eq!(asked(reconnecting().rows.pop().unwrap())[0], "Kuvo may be at work.");
    }
}
