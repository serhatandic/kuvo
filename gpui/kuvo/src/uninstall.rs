//! Windows: Kuvo uninstalled, as Installed apps asks for it (`Kuvo.exe --uninstall`): Remove Kuvo's
//! own sheet in a small window, and the same removal behind it. This PC's Kuvo says what it does and
//! does it; where it isn't running, the box's program this app carries says and does the same
//! (`kuvo-box uninstall-windows`). Either way a worker outside the app's folder finishes: it takes
//! the app away once its windows are closed.
//!
//! `--quiet`: no window. It keeps Kuvo's data unless `--all-data` says otherwise, says what it did,
//! and ends with 0 where Kuvo is being removed and 1 where it isn't.

use std::{
    os::windows::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{App, AppContext as _, Bounds, Focusable as _, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use kuvo_box::BoxClient;
use kuvo_box::areas::{RemovalSheet, RemovalStarted};
use kuvo_box::install::{Carried, REAL_APP, REAL_ROOT};
use kuvo_ui::{Appearance, Assets, Theme};
use kuvo_installed_app::App as InstalledApp;

use crate::remove_kuvo::{Ended, Follow, RemoveKuvo, RemoveKuvoEvent, Removes};

/// `CREATE_NO_WINDOW`.
const NO_WINDOW: u32 = 0x0800_0000;
/// How long the app that's open has to close.
const CLOSING: Duration = Duration::from_secs(20);

/// This PC's Kuvo, running or not.
pub struct ThisPc {
    home: PathBuf,
    program: PathBuf,
    app: Option<InstalledApp>,
    /// Its box, where it runs and said what removing it does.
    running: Mutex<Option<BoxClient>>,
}

impl ThisPc {
    /// For the app at `executable`, which carries the box's program.
    pub fn new(executable: &Path, carried: &Carried) -> Option<ThisPc> {
        Some(ThisPc { home: kuvo_box::place::home_folder()?, program: carried.installer.clone(), app: InstalledApp::around(executable), running: Mutex::new(None) })
    }

    /// For the app this is; none where it carries no box.
    pub fn of_this_app() -> Option<ThisPc> {
        let executable = std::env::current_exe().ok()?;
        ThisPc::new(&executable, &kuvo_box::install::carried(&executable)?)
    }

    /// Asks the box's program this app carries.
    fn asked(&self, words: &[&str]) -> Result<serde_json::Value, String> {
        let mut command = Command::new(&self.program);
        command.arg("uninstall-windows").args(words).stdin(Stdio::null()).stderr(Stdio::piped()).creation_flags(NO_WINDOW);
        let said = command.output().map_err(|error| format!("Kuvo’s own program couldn’t be started ({error}). Run Kuvo’s setup again, then uninstall it."))?;
        let answer: serde_json::Value = serde_json::from_slice(&said.stdout).map_err(|_| {
            eprintln!("kuvo-box uninstall-windows: {}", String::from_utf8_lossy(&said.stderr).trim());
            "Some of Kuvo’s files are damaged. Run Kuvo’s setup again, then uninstall it.".to_owned()
        })?;
        match answer["result"].as_str() {
            Some("failed" | "refused") => Err(answer["message"].as_str().unwrap_or("It couldn’t be done.").to_owned()),
            _ => Ok(answer),
        }
    }

    fn client(&self) -> Option<BoxClient> {
        let place = kuvo_box::place::this_mac_of(&self.home, REAL_ROOT, REAL_APP)?;
        Some(BoxClient::new(kuvo_box::place::server(&place, kuvo_box::place::LOCAL_LABEL).ok()?))
    }

    fn running(&self) -> Option<BoxClient> {
        self.running.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }
}

impl Removes for ThisPc {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        // (One that's just starting, or restarting, answers in a moment.)
        let mut last = String::new();
        for _ in 0..20 {
            let answer = self.asked(&["describe", REAL_ROOT])?;
            if answer["running"] != true {
                *self.running.lock().unwrap_or_else(|error| error.into_inner()) = None;
                return serde_json::from_value(answer).map_err(|_| kuvo_box::error::UNREADABLE.to_owned());
            }
            match self.client().map(|client| (client.sheet(), client)) {
                Some((Ok(sheet), client)) => {
                    *self.running.lock().unwrap_or_else(|error| error.into_inner()) = Some(client);
                    return Ok(sheet);
                }
                Some((Err(problem), _)) => last = problem,
                None => last = "it isn’t answering yet.".into(),
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Err(last)
    }

    fn remove(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted, String> {
        // (The app, where it's open, closes first, as its close button closes it. One that doesn't is
        // closed by what finishes the removal.)
        if let Some(app) = &self.app {
            let _ = app.close_windows(CLOSING);
        }
        if let Some(client) = self.running() {
            return Removes::remove(&client, choice, discard);
        }
        let discard = discard.map(|count| count.to_string());
        let words: Vec<&str> = [choice, REAL_ROOT].into_iter().chain(discard.as_deref()).collect();
        let answer = self.asked(&words)?;
        // (Started by its sign-in task since it was read: then it does it itself, as it says now.)
        if answer["running"] == true {
            self.sheet()?;
            let client = self.running().ok_or("Kuvo just started again. Try again.")?;
            return Removes::remove(&client, choice, discard.and_then(|count| count.parse().ok()));
        }
        if answer["result"] == "done" { Ok(RemovalStarted { state: "removed".into(), ..Default::default() }) } else { Err("Kuvo’s own program gave no answer. Try again.".into()) }
    }

    fn standing(&self) -> Result<RemovalSheet, String> {
        self.running().ok_or_else(|| "it isn’t running.".to_owned())?.sheet()
    }

    fn ended(&self, choice: &str) -> Result<Ended, String> {
        self.asked(&["ended", REAL_ROOT, choice]).map(|_| Ended::Whole)
    }
}

/// This PC's Kuvo, asked from the app it's running: its own box says and does it, and the program
/// this app carries says how it ended once the box has stopped.
struct InTheApp {
    client: BoxClient,
    this: ThisPc,
}

impl Removes for InTheApp {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        self.client.sheet()
    }

    fn remove(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted, String> {
        Removes::remove(&self.client, choice, discard)
    }

    fn ended(&self, choice: &str) -> Result<Ended, String> {
        self.this.ended(choice)
    }
}

/// Who removes this PC's Kuvo from the app's own Computers page.
pub fn in_the_app(client: BoxClient) -> Arc<dyn Removes> {
    match ThisPc::of_this_app() {
        Some(this) => Arc::new(InTheApp { client, this }),
        None => Arc::new(client),
    }
}

/// An app that can't ask anything, and why.
struct Cannot(String);

impl Removes for Cannot {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        Err(self.0.clone())
    }

    fn remove(&self, _: &str, _: Option<usize>) -> Result<RemovalStarted, String> {
        Err(self.0.clone())
    }
}

/// `--uninstall`: its exit status.
pub fn run(arguments: &[String], this: Result<ThisPc, String>, settings: Option<PathBuf>) -> i32 {
    if arguments.iter().any(|argument| argument == "--quiet") {
        return quietly(arguments.iter().any(|argument| argument == "--all-data"), this);
    }
    let asks: Arc<dyn Removes> = match this {
        Ok(this) => Arc::new(this),
        Err(why) => Arc::new(Cannot(why)),
    };
    gpui_platform::application().with_assets(Assets).run(move |cx: &mut App| {
        crate::yours::init(settings, cx);
        cx.set_app_identity(REAL_APP, "Kuvo");
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(600.), px(348.)), cx))),
            titlebar: Some(TitlebarOptions { title: Some("Uninstall Kuvo".into()), ..Default::default() }),
            is_resizable: false,
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            Theme::init(crate::yours::appearance(Appearance::of(window), cx), cx);
            crate::yours::follow_system(window);
            let view = cx.new(|cx| RemoveKuvo::new(Some(asks), "this PC".into(), true, true, cx).in_a_window());
            cx.subscribe(&view, |_, event, cx| match event {
                RemoveKuvoEvent::Closed | RemoveKuvoEvent::Finished => cx.quit(),
                RemoveKuvoEvent::Removed => {}
            })
            .detach();
            view.update(cx, |view, cx| view.read(cx));
            window.focus(&view.focus_handle(cx), cx);
            view
        });
        opened.expect("open Kuvo’s uninstall window");
        cx.activate(true);
    });
    0
}

fn quietly(all: bool, this: Result<ThisPc, String>) -> i32 {
    let say = kuvo_installed_app::console::say;
    let removed = this.and_then(|this| {
        let plan = this.sheet()?;
        if let Some(why) = plan.why {
            return Err(why);
        }
        // (Where there's only the app, that's all there is to choose.)
        let choice = match plan.choices.as_slice() {
            [only] => only,
            _ => plan.choice(if all { "all" } else { "keep" }).ok_or("Kuvo didn’t say how it’s removed.")?,
        };
        if let Some(why) = &choice.why {
            return Err(why.clone());
        }
        if choice.id == "all" && !plan.uncommitted.is_empty() {
            let lines: Vec<&str> = plan.uncommitted.iter().map(|tree| tree.line.as_str()).collect();
            return Err(format!("Some worktrees have changes that aren’t committed, which deleting everything would delete: {}. Commit them, or uninstall Kuvo from Installed apps, where you can choose to delete them.", lines.join("; ")));
        }
        let started = this.remove(&choice.id, None)?;
        if started.state != "removed" {
            let mut follow = Follow::default();
            loop {
                std::thread::sleep(Follow::EVERY);
                if let Some(outcome) = follow.heard(this.standing()) {
                    outcome?;
                    break;
                }
            }
            this.ended(&choice.id)?;
        }
        let words = plan.done.for_choice(&choice.id);
        Ok(format!("{}. {}", words.title, words.line))
    });
    match removed {
        Ok(words) => {
            say(&words);
            0
        }
        Err(problem) => {
            say(&format!("Kuvo wasn’t removed: {problem}"));
            1
        }
    }
}
