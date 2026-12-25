//! `kuvo-box uninstall-linux`: Kuvo's uninstall in a terminal (`install.sh --uninstall`). It's Remove
//! Kuvo's own sheet, in the same words, with the same two choices, and the same removal behind it.
//! This computer's Kuvo says what it does and does it; where it isn't running, the same is said and
//! done from here.

use std::{
    fs::File,
    io::{BufRead as _, BufReader, Write as _},
    process::ExitCode,
    time::{Duration, Instant},
};

use kuvo_server::ServeRecord;
use kuvo_services::settings::removal_while_stopped;
use kuvo_setup::leaving::{self, Choice, Job, Places};
use kuvo_store::files;
use serde_json::{Value, json};

/// How long the setup has to let this computer go, and its files to go after that: one with a lot in
/// it takes a while to erase.
const REMOVING: Duration = Duration::from_secs(900);

/// How often a Kuvo that's still at work is asked whether it answers at all, and how long it has to.
const LOOK: Duration = Duration::from_secs(2);
const ANSWERS: Duration = Duration::from_secs(10);
/// How long a Kuvo that runs may say nothing before it's taken to be stuck.
const SILENT: Duration = Duration::from_secs(60);

type Done<T> = Result<T, String>;

pub fn run(choice: Option<Choice>) -> ExitCode {
    match uninstall(choice) {
        Ok(()) => ExitCode::SUCCESS,
        Err(words) => {
            eprintln!("{words}");
            ExitCode::FAILURE
        }
    }
}

fn uninstall(given: Option<Choice>) -> Done<()> {
    let places = Places::for_account().map_err(broke)?;
    let alone = places.only_the_app().map_err(broke)?;
    let unfinished = places.unfinished().map_err(broke)?;
    if alone && !unfinished && !places.app_goes() && !places.app_left() && !places.home.exists() {
        println!("Kuvo isn’t installed here.");
        return Ok(());
    }
    if leaving::rented(&places.home) {
        return Err(leaving::RENTED.into());
    }
    let runtime = crate::runtime().map_err(broke)?;
    let (running, sheet) = match if alone { None } else { runtime.block_on(Running::find(&places))? } {
        Some((running, sheet)) => (Some(running), sheet),
        None => (None, runtime.block_on(removal_while_stopped::describe(&places.home, alone, unfinished))),
    };
    if let Some(why) = sheet["why"].as_str() {
        return Err(why.into());
    }
    let mut terminal = Terminal::open();
    let Some((choice, discard)) = chosen(&sheet, given, alone, terminal.as_mut())? else {
        println!("Nothing was removed.");
        return Ok(());
    };
    if let Some(why) = removal_while_stopped::refusal(&sheet, choice, discard) {
        return Err(why);
    }
    // (Asked from here, not from the app: it would only show a Kuvo that's going.)
    places.close_app().map_err(|error| error.to_string())?;
    println!("Removing Kuvo…");
    let mut problems = if alone {
        places.remove_app_alone(choice).map_err(broke)?.problems
    } else if let Some(running) = &running {
        let mut asked = json!({"choice": choice});
        if let Some(discard) = discard {
            asked["discard"] = discard.into();
        }
        runtime.block_on(running.ask_patiently(Some(asked), &mut Silence::new(&places))).map_err(|failed| match failed {
            Failed::Said(why) => why,
            Failed::Unheard => "Kuvo stopped while it was asked to remove itself. Run this again.".into(),
        })?;
        runtime.block_on(running.until_it_stops())?;
        ended(&places, choice)?
    } else {
        leaving::forget_failed(&places.home);
        let job = Job { choice, after: 0, backup: None, left_setup: false, format_version: 1 };
        leaving::hand_over(&places.home, &job).map_err(broke)?;
        ended(&places, choice)?
    };
    if places.app_goes() && problems.is_empty() {
        problems.push("The app is still here. Run this again to remove it.".into());
    }
    let done = &sheet["done"][word(choice)];
    if !problems.is_empty() {
        return Err(format!("{}, but not all of it:\n  {}", text(&done["title"]), problems.join("\n  ")));
    }
    println!("{}. {}", text(&done["title"]), if alone && !places.home.exists() { format!("Nothing of it is left on this {}.", kuvo_os::platform::KIND_NAME) } else { text(&done["line"]).to_owned() });
    Ok(())
}

/// Waits until the worker is done; what it couldn't take away, in words.
fn ended(places: &Places, choice: Choice) -> Done<Vec<String>> {
    let stopped = match places.wait_ended(choice, REMOVING) {
        Ok(left) => return Ok(left),
        Err(stopped) => stopped,
    };
    // (Its folder was set aside and couldn't all be deleted: what's left is tried from here, and said.)
    if choice == Choice::All && places.only_the_app().map_err(broke)? {
        return Ok(places.remove_app_alone(choice).map_err(broke)?.problems);
    }
    Err(stopped.to_string())
}

fn broke(error: impl std::fmt::Display) -> String {
    format!("Kuvo couldn’t be removed: {error}")
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn word(choice: Choice) -> &'static str {
    match choice {
        Choice::Keep => "keep",
        Choice::All => "all",
    }
}

/// What's removed, and the worktrees whose uncommitted work goes with it: as it was asked, or as the
/// person says now. None: nothing is.
fn chosen(sheet: &Value, given: Option<Choice>, alone: bool, mut terminal: Option<&mut Terminal>) -> Done<Option<(Choice, Option<u64>)>> {
    // (With only the app here there's one thing to do, and nothing of anyone's to lose.)
    let choice = match given {
        None if alone && terminal.is_none() => Choice::All,
        Some(given) => given,
        None => {
            let Some(terminal) = terminal.as_mut() else {
                return Err("Say what to remove, as there’s no one to ask here: --uninstall --keep-data keeps Kuvo’s data for a reinstall, --uninstall --all-data erases it.".into());
            };
            let Some(choice) = terminal.choose(sheet)? else { return Ok(None) };
            choice
        }
    };
    let worktrees = sheet["uncommitted"].as_array().map_or(&[][..], Vec::as_slice);
    if choice == Choice::Keep || worktrees.is_empty() {
        return Ok(Some((choice, None)));
    }
    let Some(terminal) = terminal else { return Ok(Some((choice, None))) };
    terminal.say("\nThese have changes that aren’t committed:")?;
    for worktree in worktrees {
        terminal.say(&format!("  {}", text(&worktree["line"])))?;
    }
    let sure = terminal.ask(&format!("{}? Type yes, or Enter to cancel: ", text(&sheet["discard"])))?;
    Ok(sure.eq_ignore_ascii_case("yes").then_some((choice, Some(worktrees.len() as u64))))
}

/// The person at the terminal. The script itself comes in on standard input, so they're asked on the
/// terminal's own.
struct Terminal {
    reads: BufReader<File>,
    writes: File,
}

impl Terminal {
    fn open() -> Option<Self> {
        let terminal = File::options().read(true).write(true).open("/dev/tty").ok()?;
        Some(Self { reads: BufReader::new(terminal.try_clone().ok()?), writes: terminal })
    }

    fn say(&mut self, words: &str) -> Done<()> {
        writeln!(self.writes, "{words}").map_err(broke)
    }

    fn ask(&mut self, words: &str) -> Done<String> {
        write!(self.writes, "{words}").and_then(|()| self.writes.flush()).map_err(broke)?;
        let mut said = String::new();
        self.reads.read_line(&mut said).map_err(broke)?;
        Ok(said.trim().to_owned())
    }

    /// The sheet, and which of its choices is taken; none where none is.
    fn choose(&mut self, sheet: &Value) -> Done<Option<Choice>> {
        let choices: Vec<&Value> = sheet["choices"].as_array().into_iter().flatten().collect();
        self.say(&format!("\n{}\n{}", text(&sheet["title"]), text(&sheet["line"])))?;
        if let Some(problem) = sheet["problem"].as_str() {
            self.say(problem)?;
        }
        for (at, choice) in choices.iter().enumerate() {
            let size = choice["size"].as_str().map(|size| format!(" ({size})")).unwrap_or_default();
            self.say(&format!("\n  {}  {}{size}\n     {}", at + 1, text(&choice["title"]), text(&choice["line"])))?;
            if let Some(why) = choice["why"].as_str() {
                self.say(&format!("     Not now: {why}"))?;
            }
        }
        if let Some(moves) = sheet["mainMoves"].as_str() {
            self.say(&format!("\n{moves}"))?;
        }
        let numbers = if choices.len() == 1 { "1" } else { "1 or 2" };
        let said = self.ask(&format!("\nType {numbers}, or Enter to cancel: "))?;
        let picked = said.parse::<usize>().ok().and_then(|said| choices.get(said.checked_sub(1)?));
        Ok(picked.and_then(|picked| serde_json::from_value(picked["id"].clone()).ok()))
    }
}

/// Why Kuvo didn't do what it was asked: it said so, or wasn't heard at all.
enum Failed {
    Said(String),
    Unheard,
}

/// How long this computer's Kuvo has said nothing.
struct Silence {
    since: Instant,
    began: Instant,
    told: bool,
    stop: String,
}

impl Silence {
    fn new(places: &Places) -> Self {
        let now = Instant::now();
        Self { since: now, began: now, told: false, stop: format!("sh {} off", places.home.join("bin/kuvo-start").display()) }
    }

    fn heard(&mut self) {
        self.since = Instant::now();
    }

    fn check(&self) -> Done<()> {
        if self.since.elapsed() < SILENT {
            return Ok(());
        }
        Err(format!("Kuvo runs here but doesn’t answer, so nothing was removed. Stop it with “{}”, then run this again.", self.stop))
    }

    /// Said once, where it takes a while.
    fn say_it_looks(&mut self, answers: bool) {
        if answers && !self.told && self.began.elapsed() > LOOK * 2 {
            self.told = true;
            println!("Kuvo is looking for work in its worktrees that isn’t committed. With many of them this can take a few minutes…");
        }
    }
}

/// This computer's Kuvo, where it runs.
struct Running {
    client: reqwest::Client,
    address: String,
    password: String,
}

impl Running {
    /// This computer's Kuvo and what it says removing it does; none where it doesn't run: it's
    /// removed from here then. One that runs is always the one asked, however long it takes: only it
    /// can leave your setup first, so your other computers know.
    async fn find(places: &Places) -> Done<Option<(Self, Value)>> {
        let mut silent = Silence::new(places);
        loop {
            if !places.still_running().map_err(broke)?.contains(&"server") {
                return Ok(None);
            }
            // (One that has just started has no address yet, or none that answers.)
            if let Some(running) = Self::recorded(places) {
                match running.ask_patiently(None, &mut silent).await {
                    Ok(sheet) => return Ok(Some((running, sheet))),
                    Err(Failed::Said(why)) => return Err(why),
                    Err(Failed::Unheard) => {}
                }
            }
            silent.check()?;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    fn recorded(places: &Places) -> Option<Self> {
        let record: ServeRecord = serde_json::from_slice(&files::read(&places.home.join("run/serve.json")).ok()??).ok()?;
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().ok()?;
        Some(Self { client, address: format!("http://127.0.0.1:{}/kuvo", record.port), password: record.password })
    }

    /// `ask`, for as long as Kuvo answers anything else: it looks at every worktree for this.
    async fn ask_patiently(&self, body: Option<Value>, silent: &mut Silence) -> Result<Value, Failed> {
        let asked = self.ask(body);
        tokio::pin!(asked);
        loop {
            tokio::select! {
                said = &mut asked => return said,
                () = tokio::time::sleep(LOOK) => {
                    let answers = self.request("info", None).timeout(ANSWERS).send().await.is_ok();
                    if answers {
                        silent.heard();
                    }
                    silent.check().map_err(Failed::Said)?;
                    silent.say_it_looks(answers);
                }
            }
        }
    }

    // (Asked as the app on this computer asks.)
    fn request(&self, route: &str, body: Option<Value>) -> reqwest::RequestBuilder {
        let address = format!("{}/{route}", self.address);
        match &body {
            Some(body) => self.client.post(address).json(body),
            None => self.client.get(address),
        }.basic_auth("opencode", Some(&self.password)).header("x-kuvo-from", "app").header("x-kuvo-route-version", "1")
    }

    /// What removing it does (`kuvo/removal`); with `body`, removes it.
    async fn ask(&self, body: Option<Value>) -> Result<Value, Failed> {
        let unheard = |_| Failed::Unheard;
        let said = self.request("removal", body).send().await.map_err(unheard)?;
        let (fine, said) = (said.status().is_success(), said.json::<Value>().await.map_err(unheard)?);
        if fine { Ok(said) } else { Err(Failed::Said(said["message"].as_str().map_or_else(|| broke("it didn’t say why"), str::to_owned))) }
    }

    /// Follows the removal until this computer's Kuvo stops, which is when the rest is done outside it.
    async fn until_it_stops(&self) -> Done<()> {
        let until = Instant::now() + REMOVING;
        let mut quiet = 0;
        while quiet < 2 {
            match tokio::time::timeout(SILENT, self.ask(None)).await {
                Ok(Ok(sheet)) if sheet["problem"].is_string() => return Err(text(&sheet["problem"]).into()),
                Ok(Ok(_)) => quiet = 0,
                Ok(Err(_)) | Err(_) => quiet += 1,
            }
            if Instant::now() >= until {
                return Err("Kuvo hasn’t finished removing itself. Run this again later to see.".into());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(dirty: usize) -> Value {
        let trees: Vec<Value> = (0..dirty).map(|at| json!({"line": format!("app · tree-{at}")})).collect();
        json!({"choices": [{"id": "keep"}, {"id": "all"}], "uncommitted": trees})
    }

    /// With no one to ask, nothing that can be lost goes unless it was said on the command line, and
    /// uncommitted work never does.
    #[test]
    fn with_no_one_to_ask_only_what_was_said_is_removed() {
        assert!(chosen(&sheet(0), None, false, None).unwrap_err().contains("--keep-data"));
        assert_eq!(chosen(&sheet(2), Some(Choice::Keep), false, None).unwrap(), Some((Choice::Keep, None)));
        let all = chosen(&sheet(2), Some(Choice::All), false, None).unwrap().unwrap();
        assert!(removal_while_stopped::refusal(&sheet(2), all.0, all.1).is_some(), "the uncommitted work wasn’t confirmed");
        assert_eq!(chosen(&sheet(0), None, true, None).unwrap(), Some((Choice::All, None)), "only the app is here");
    }
}
