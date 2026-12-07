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
    let running = if alone { None } else { runtime.block_on(Running::find(&places)) };
    let sheet = match &running {
        Some(running) => runtime.block_on(running.ask(None))?,
        None => runtime.block_on(removal_while_stopped::describe(&places.home, alone, unfinished)),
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
        runtime.block_on(running.ask(Some(asked)))?;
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

/// This computer's Kuvo, where it runs.
struct Running {
    client: reqwest::Client,
    address: String,
    password: String,
}

impl Running {
    /// None where it doesn't run, or doesn't answer: it's removed from here then.
    async fn find(places: &Places) -> Option<Self> {
        let record = files::read(&places.home.join("run/serve.json")).ok()??;
        let record: ServeRecord = serde_json::from_slice(&record).ok()?;
        if !places.still_running().ok()?.contains(&"server") {
            return None;
        }
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(60)).build().ok()?;
        let running = Self { client, address: format!("http://127.0.0.1:{}/kuvo/removal", record.port), password: record.password };
        running.ask(None).await.ok().map(|_| running)
    }

    /// What removing it does (`kuvo/removal`); with `body`, removes it.
    async fn ask(&self, body: Option<Value>) -> Done<Value> {
        let asked = match &body {
            Some(body) => self.client.post(&self.address).json(body),
            None => self.client.get(&self.address),
        };
        // (Asked as the app on this computer asks.)
        let said = asked.basic_auth("opencode", Some(&self.password)).header("x-kuvo-from", "app").header("x-kuvo-route-version", "1").send().await.map_err(broke)?;
        let (fine, said) = (said.status().is_success(), said.json::<Value>().await.map_err(broke)?);
        if fine { Ok(said) } else { Err(said["message"].as_str().map_or_else(|| broke("it didn’t say why"), str::to_owned)) }
    }

    /// Follows the removal until this computer's Kuvo stops, which is when the rest is done outside it.
    async fn until_it_stops(&self) -> Done<()> {
        let until = Instant::now() + REMOVING;
        let mut quiet = 0;
        while quiet < 2 {
            match self.ask(None).await {
                Ok(sheet) if sheet["problem"].is_string() => return Err(text(&sheet["problem"]).into()),
                Ok(_) => quiet = 0,
                Err(_) => quiet += 1,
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
