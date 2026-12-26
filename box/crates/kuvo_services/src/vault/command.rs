//! Hand approved values to an owned child, and redact output inside the vault.
use std::{
    collections::{HashSet, VecDeque},
    env,
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use kuvo_os::platform::{Environment, Platform};
use kuvo_os::process::{Spawn, Stdio};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

use super::{
    Error, Hidden, Item, Kind, Result,
    activity::{Action, Entry},
    asks::{AskKind, Decision},
    broker::{Allowed, UseDenied, Weighed, Where},
    fill::text,
    helper::millis,
    identity::Identity,
    items::one_line,
    mask,
    routes::{Local, Resident},
    tools::Answer,
};

const MOST_KEPT: usize = 4 * 1024 * 1024;
const MOST_OUTPUT: usize = 64 * 1024;
/// The longest value a variable takes (one environment string on Linux is at most 128 KB; all of
/// Windows' together at most 32,767 characters): a longer one goes in `files`.
const MOST_VARIABLE: usize = if cfg!(windows) { 30_000 } else { 120_000 };
/// How long a command's output is still read once it has ended (a program it left running may
/// keep its output open).
const OUTPUT_AFTER: Duration = Duration::from_secs(2);
/// The longest line of a command the app's card shows whole.
const LINE_SHOWN: usize = 400;

struct Wanted {
    variable: String,
    item: Item,
    field: String,
    /// Its value comes as the path of a private copy (a file always does).
    as_file: bool,
}

impl Resident {
    pub(super) async fn run_tool(
        self: &Arc<Self>,
        caller: &Identity,
        args: &Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<Answer> {
        let command = text(args, "command").unwrap_or_default().trim();
        let why = text(args, "why").unwrap_or_default();
        if command.is_empty() {
            return Ok(Answer::failure("Give the command to run."));
        }
        if why.trim().is_empty() {
            return Ok(Answer::failure("Say why you need these values."));
        }
        let mut named = Vec::new();
        for (key, as_file) in [("variables", false), ("files", true)] {
            match args.get(key) {
                None | Some(Value::Null) => {}
                Some(Value::Object(each)) => named.extend(each.iter().map(|(variable, item)| (variable.clone(), item.clone(), as_file))),
                Some(_) => return Ok(Answer::failure(format!("Give `{key}` as {{\"VARIABLE\": \"item name\"}}."))),
            }
        }
        if named.is_empty() {
            return Ok(Answer::failure("Name at least one variable and the item it gets."));
        }

        // (Before the activity, the card or a notice has it.)
        let (why, words) = self.hear_why(caller, why).await?;
        let program = program_of(command);
        let place = Where {
            program: Some(program),
            why: Some(why),
            words: Some(words),
            site: None,
        };
        let wanted = self.on_lane(move |resident| {
            // (An item another computer keeps is in the setup's list, not this vault.)
            let listed = resident.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten().unwrap_or_default();
            resident.with(|local| {
                let mut seen = HashSet::new();
                named.iter().map(|(variable, value, as_file)| {
                    if !valid_variable(variable) {
                        return Err(Error::refused(400, format!("“{}” isn't a variable's name.", one_line(variable, 40))));
                    }
                    if !seen.insert(variable.to_ascii_uppercase()) {
                        return Err(Error::refused(400, format!("{variable} is named twice: give it one item.")));
                    }
                    let name = value.as_str().ok_or_else(|| Error::refused(400, format!("Name the item {variable} gets.")))?;
                    let (item, field) = if let Some(item) = local.vault.named(name)? {
                        (Some(item), None)
                    } else if let Some((item, field)) = name.rsplit_once('.').filter(|(item, _)| !item.is_empty()) {
                        (local.vault.named(item)?, Some(field.trim().to_lowercase()))
                    } else {
                        (None, None)
                    };
                    let Some(item) = item.filter(Item::for_agents) else {
                        return Err(missing_here(resident, &listed.items, name));
                    };
                    if item.only_for_signing_in() {
                        return Err(Error::refused(403, format!("“{}” is only for signing in, in the browser: use browser_sign_in. It's never handed to a command.", item.name)));
                    }
                    if !item.for_commands() {
                        return Err(Error::refused(403, "Use SSH keys through Kuvo’s SSH agent, not through a command."));
                    }
                    let field: String = field_of(&item, field.as_deref())?.into();
                    let as_file = *as_file || item.kind == Kind::File && field == "file";
                    // (Before anyone is asked: a value no variable can hold goes in `files`.)
                    if !as_file && local.vault.values(&item.id)?.get(&field).is_some_and(|value| !fits_variable(value.expose())) {
                        return Err(Error::refused(400, format!("“{}” is too long for a variable, or holds a character one can't: name it in `files` instead.", item.name)));
                    }
                    Ok(Wanted { variable: variable.clone(), item, field, as_file })
                }).collect::<Result<Vec<_>>>()
            })
        }).await?;
        // Each item as its own rules say, then the command as the conversation's mode and rules
        // say: one card for all of it, never two.
        let mut unique = HashSet::new();
        let (mut allowed, mut asking) = (Vec::new(), Vec::new());
        for wanted in &wanted {
            if !unique.insert(&wanted.item.id) {
                continue;
            }
            match self.weigh(&wanted.item, caller, &place, true).await? {
                Weighed::Allowed(how) => allowed.push((wanted.item.clone(), how)),
                Weighed::Refused(message) => return Ok(Answer::failure(message)),
                Weighed::Ask => asking.push(wanted.item.clone()),
            }
        }
        let items: Vec<Item> = allowed.iter().map(|(item, _)| item.clone()).chain(asking.iter().cloned()).collect();
        let mode_asks = match self.command_standing(caller, &items, &place, command).await? {
            Err(refused) => return Ok(Answer::failure(refused)),
            Ok(asks) => asks,
        };
        if mode_asks || !asking.is_empty() {
            // (The card shows the command as it runs: nothing hidden on it, no line cut short.)
            if let Some(why) = unshowable(command) {
                return Ok(Answer::failure(why));
            }
            let mut question = self.broker.question(AskKind::Use, caller).await;
            question.asking_names = asking.iter().map(|item| item.name.clone()).collect();
            question.always &= !asking.is_empty();
            let named = asking.first().or(items.first());
            question.item = named.map(|item| item.id.clone());
            question.item_name = named.map(|item| item.name.clone());
            question.item_names = items.iter().map(|item| item.name.clone()).collect();
            question.command = Some(command.to_owned());
            // The exact invocation, project and item revisions must match a retry. (Its why is in
            // `words`: this digest has no key, and is kept on disk.)
            let mut invocation = args.clone();
            invocation.remove("why");
            question.context = Some(super::asks::context(&serde_json::json!([
                invocation, caller.folder, wanted.iter().map(|w| (&w.variable, &w.item.id, w.item.changed, &w.item.revision, &w.field, w.as_file)).collect::<Vec<_>>()
            ])));
            question.why = place.why.clone();
            question.words = place.words.clone();
            let mut answer = self.broker.wait(question, cancel).await?;
            if answer.decision == Decision::No && asking.is_empty() {
                let (items, user, place, by) = (items.clone(), caller.clone(), place.clone(), answer.by.clone());
                self.block(move |local| items.iter().try_for_each(|item| local.note_agent(Action::Declined, Some(item), &user, &place, None, by.as_deref()))).await?;
                answer.acknowledge()?;
                return Ok(Answer::failure("The user didn't let this command run."));
            }
            match self.settle(&asking, caller, &place, answer).await? {
                Ok(how) => allowed.extend(asking.iter().cloned().zip(how)),
                Err(UseDenied::Refused(message)) => return Ok(Answer::failure(message)),
            }
            // (The mode as it is now counts; a Block that came meanwhile still refuses.)
            if let Err(refused) = self.command_standing(caller, &items, &place, command).await? {
                return Ok(Answer::failure(refused));
            }
        }
        let folder = caller
            .folder
            .as_ref()
            .filter(|folder| folder.is_dir())
            .unwrap_or(&self.broker.account)
            .clone();
        let timeout = args
            .get("timeout")
            .and_then(|value| {
                value
                    .as_f64()
                    .or_else(|| value.as_str()?.trim().parse().ok())
            })
            .filter(|n| !n.is_nan() && *n != 0.0)
            .unwrap_or(300.0);
        let seconds = timeout.min(600.0).max(1.0);
        let (scratch_root, user, command) =
            (self.broker.home.join("run/vault-run"), caller.clone(), command.to_owned());
        let (used, used_place) = (allowed.clone(), place.clone());
        let (spawn, scratch, hidden, variables) = self.block(move |local| {
            kuvo_store::files::create_private_dirs(&scratch_root).map_err(|error| {
                Error::disk("Couldn't prepare the vault's temporary folder.", error)
            })?;
            let scratch = tempfile::Builder::new()
                .tempdir_in(scratch_root)
                .map_err(|error| {
                    Error::disk("Couldn't prepare the vault's temporary folder.", error)
                })?;
            let mut environment = command_environment();
            let mut hidden = Vec::new();
            let mut credentials = Vec::new();
            for wanted in &wanted {
                let mut values = local.vault.values_for_use(&wanted.item)?;
                let value = values.remove(&wanted.field).ok_or_else(|| {
                    Error::refused(
                        400,
                        format!("“{}” has no {} kept.", wanted.item.name, wanted.field),
                    )
                })?;
                let env_value = if wanted.as_file {
                    let bytes = if wanted.item.kind == Kind::File && wanted.field == "file" {
                        Zeroizing::new(super::crypto::decode_base64(value.expose()))
                    } else {
                        Zeroizing::new(value.expose().as_bytes().to_vec())
                    };
                    prepare_file(scratch.path(), wanted, &bytes, &mut hidden)?.into_os_string()
                } else {
                    let env_value = OsString::from(value.expose());
                    if !fits_variable(value.expose()) {
                        return Err(Error::refused(400, format!("“{}” is too long for a variable, or holds a character one can't: name it in `files` instead.", wanted.item.name)));
                    }
                    hidden.push(Hidden::new(wanted.item.name.clone(), value));
                    credentials.push(OsString::from(&wanted.variable));
                    env_value
                };
                environment.insert(wanted.variable.clone().into(), env_value);
            }
            // (Paused since it was allowed: nothing is handed over.)
            if let Some((item, why)) = paused_use(local, &used, &user)? {
                local.note_agent(Action::Refused, Some(&item), &user, &used_place, Some("paused"), None)?;
                return Err(Error::refused(403, why));
            }
            for (item, how) in &used {
                let now = millis();
                let entry = Entry::agent(Action::Used, Some(item), &user, &used_place, Some(how.as_str()), None, now)?;
                local.vault.note_used(&item.id, now, entry)?;
            }
            let mut spawn = shell(environment, &folder, &command)?;
            spawn.stdout = Stdio::Pipe;
            spawn.stderr = Stdio::Pipe;
            Ok((spawn, scratch, hidden, credentials))
        }).await?;
        // Paused, or its conversation stopped, while it runs: it's stopped, and the answer says why.
        let stop = cancel.child_token();
        let why_stopped = Arc::new(Mutex::new(None::<String>));
        let running = self.broker.reader.native_running(&caller.session).await;
        let watch = tokio::spawn(self.clone().stop_when_paused(
            caller.clone(),
            allowed.clone(),
            place.clone(),
            running,
            stop.clone(),
            why_stopped.clone(),
        ));
        // A thread of its own, not the capped blocking pool: a command can run for ten minutes.
        let output = kuvo_os::threads::own_thread("kuvo-vault-command", move || {
            let _scratch = scratch;
            let outcome = run(spawn, &variables, Duration::from_secs_f64(seconds), &stop);
            match outcome {
                Ok(ended) => {
                    // (Only where the watch stopped it: a command that ended by itself says so.)
                    let why = ended.stopped.then(|| why_stopped.lock().ok().and_then(|why| why.clone())).flatten();
                    ended.answer(&hidden, seconds, why.as_deref())
                }
                Err(_) => Answer::failure("The vault command couldn't be started or read."),
            }
        })
        .await
        .map_err(|_| Error::refused(503, "The vault's command worker stopped."));
        watch.abort();
        output
    }

    /// Whether the conversation's mode asks before `command` (Ask First, Accept Edits, Auto, or a
    /// mode that can't be read: yes; Full Access: no), after Settings › Permissions and the
    /// conversation's rules have their say by the check its agent's own commands go through: a
    /// Block refuses (`Err`, noted for each item), an Allow rule for it skips the mode's ask.
    async fn command_standing(&self, caller: &Identity, items: &[Item], place: &Where, command: &str) -> Result<std::result::Result<bool, String>> {
        use kuvo_agents::permissions::{ConfigLocation, Standing, command_standing};
        use kuvo_store::session_rules;
        // (A subagent works under its conversation's mode and rules.)
        let session = self.broker.reader.conduct(&caller.root).await.unwrap_or_default();
        let location = if self.broker.desktop { ConfigLocation::Desktop } else { ConfigLocation::Machine };
        let folder = caller.folder.as_ref().filter(|folder| folder.is_dir()).unwrap_or(&self.broker.account);
        let standing = command_standing(&self.broker.home, location, folder, &session, command).await;
        let refused = match standing {
            Ok(Standing::Refused) => "Settings › Permissions don't let this command run.",
            Err(_) => "Kuvo couldn’t check this computer’s permissions for this command, so it didn’t run.",
            Ok(Standing::Asks) => return Ok(Ok(true)),
            Ok(Standing::Allowed) => return Ok(Ok(false)),
            Ok(Standing::ByMode) => {
                let (home, desktop) = (self.broker.home.clone(), self.broker.desktop);
                let free = tokio::task::spawn_blocking(move || {
                    let here = session_rules::Here::read(&home, desktop);
                    session_rules::mode(&session, &here) == Some(session_rules::Approval::FullAccess)
                }).await.unwrap_or(false);
                return Ok(Ok(!free));
            }
        };
        let (items, caller, place) = (items.to_vec(), caller.clone(), place.clone());
        self.block(move |local| items.iter().try_for_each(|item| local.note_agent(Action::Refused, Some(item), &caller, &place, Some("blocked"), None))).await?;
        Ok(Err(refused.into()))
    }

    /// Watches a running command: once an item it uses, its bot or its conversation is paused, or
    /// the conversation that was running stops, the command is stopped (`stop`) and `why` says so.
    async fn stop_when_paused(
        self: Arc<Self>,
        caller: Identity,
        used: Vec<(Item, Allowed)>,
        place: Where,
        was_running: bool,
        stop: CancellationToken,
        why: Arc<Mutex<Option<String>>>,
    ) {
        let mut changes = self.changes.subscribe();
        loop {
            let (user, used_, place_) = (caller.clone(), used.clone(), place.clone());
            let paused = self.block(move |local| {
                let paused = paused_use(local, &used_, &user)?;
                if let Some((item, _)) = &paused {
                    local.note_agent(Action::Refused, Some(item), &user, &place_, Some("paused"), None)?;
                }
                Ok(paused.map(|(_, why)| why))
            }).await.ok().flatten();
            let ended = (was_running && !self.broker.reader.native_running(&caller.session).await)
                .then(|| "its conversation stopped.".to_owned());
            if let Some(reason) = paused.or(ended) {
                if let Ok(mut why) = why.lock() {
                    *why = Some(reason);
                }
                stop.cancel();
                return;
            }
            tokio::select! {
                () = stop.cancelled() => return,
                _ = changes.changed() => {}
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }
}

/// The first of `used` that's paused now (by itself, for its bot or conversation, or all), and why.
fn paused_use(local: &mut Local, used: &[(Item, Allowed)], caller: &Identity) -> Result<Option<(Item, String)>> {
    let everyone = local.vault.paused_for(caller.bot.as_ref().map(|bot| bot.id.as_str()), Some(&caller.root))?;
    for (item, _) in used {
        if let Some(why) = local.vault.item_paused(&item.id)?.or_else(|| everyone.clone()) {
            return Ok(Some((item.clone(), why)));
        }
    }
    Ok(None)
}

/// The program a command runs, for the activity: the name of its first word past any
/// `NAME=value`, none where that word holds a quote, `$` or backtick. Never the command's text.
fn program_of(command: &str) -> String {
    command
        .split_whitespace()
        .find(|word| !word.contains('='))
        .filter(|word| !word.contains(['$', '`', '"', '\'']))
        .and_then(|word| Path::new(word).file_name()?.to_str())
        .map(|name| one_line(name, 60))
        .unwrap_or_default()
}

/// Whether one variable can hold `value` on this system.
fn fits_variable(value: &str) -> bool {
    !value.contains('\0') && value.len() <= MOST_VARIABLE
}

/// Why a command can't be put to the person as it is: a character that would hide part of it
/// on the card (a carriage return, a terminal code, a direction mark), or a line too long to show
/// whole.
fn unshowable(command: &str) -> Option<String> {
    let hides = |c: char| (c.is_control() && c != '\n' && c != '\t')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
    if command.contains(hides) {
        return Some("The command has a character that would hide part of it when the user is asked (a carriage return, a terminal code or a direction mark). Write it without one.".into());
    }
    command.lines().any(|line| line.chars().count() > LINE_SHOWN).then(|| {
        format!("A line of the command is longer than the {LINE_SHOWN} characters the user is shown. Break it over lines, or put it in a script file first.")
    })
}

/// Why `name` can't be used on this computer: kept only on another one, not here yet, or not in
/// the vault at all.
fn missing_here(resident: &Resident, listed: &[Item], name: &str) -> Error {
    let lower = name.to_lowercase();
    let find = |name: &str| listed.iter().find(|item| item.for_agents() && (item.id == name || item.name.to_lowercase() == name));
    let item = find(&lower).or_else(|| lower.rsplit_once('.').and_then(|(item, _)| find(item)));
    match item {
        Some(item) => match resident.kept_elsewhere(&item.id) {
            Some(computer) => Error::refused(409, format!("“{}” is kept only on {computer}, so a command on this computer can't use it.", item.name)),
            None => Error::refused(409, format!("“{}” hasn't reached this computer yet. Try again in a moment.", item.name)),
        },
        None => Error::refused(404, format!("There's no item “{}” in the vault. See what you may use with vault_items.", one_line(name, 80))),
    }
}

/// The user's shell, as a login shell, or Git for Windows' Bash.
fn shell(environment: kuvo_os::platform::Environment, folder: &Path, command: &str) -> Result<Spawn> {
    kuvo_agents::login_path::agent_shell(environment, folder, command)
        .map_err(|error| Error::refused(503, error.to_string()))
}

fn valid_variable(name: &str) -> bool {
    name.len() <= 64
        && name
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn field_of<'a>(item: &'a Item, requested: Option<&'a str>) -> Result<&'a str> {
    if let Some(field) = requested.filter(|field| !field.is_empty()) {
        if item.fields.iter().any(|each| each == field) {
            return Ok(field);
        }
        let fields = if item.fields.is_empty() {
            String::new()
        } else {
            format!(": it has {}", item.fields.join(", "))
        };
        return Err(Error::refused(
            400,
            format!("“{}” has no field “{field}”{fields}.", item.name),
        ));
    }
    let field = match item.kind {
        Kind::Login => "password",
        Kind::File => "file",
        Kind::Note => "text",
        Kind::Key if item.fields.len() == 1 => &item.fields[0],
        Kind::Key => "value",
    };
    if item.fields.iter().any(|each| each == field) {
        return Ok(field);
    }
    let fields = if item.fields.is_empty() {
        "it has none".into()
    } else {
        item.fields.join(", ")
    };
    Err(Error::refused(
        400,
        format!(
            "Say which of “{}”'s fields: {fields} (`{}.<field>`).",
            item.name, item.name
        ),
    ))
}

/// A private copy of `bytes` for one variable: a file keeps its own name where every system
/// takes it (tools look at its ending); a key's or note's text is `<variable>.txt`. It goes with
/// the command's folder.
fn prepare_file(
    scratch: &Path,
    wanted: &Wanted,
    bytes: &[u8],
    hidden: &mut Vec<Hidden>,
) -> Result<PathBuf> {
    let own = (wanted.item.kind == Kind::File).then_some(wanted.item.file_name.as_deref()).flatten();
    let filename = own
        .and_then(safe_file_name)
        .or_else(|| safe_file_name(&format!("{}.txt", wanted.variable.to_lowercase())))
        .unwrap_or_else(|| "value.txt".into());
    // (`_` first: a variable called AUX or CON is no device's name on Windows.)
    let file = scratch.join(format!("_{}", wanted.variable)).join(filename);
    kuvo_store::files::write_secret(&file, bytes)
        .map_err(|error| Error::disk("Couldn't prepare the vault's file.", error))?;
    hidden.extend(Hidden::file(&wanted.item.name, bytes));
    Ok(file)
}

/// `name` as one file's name on every system, where it is one: no folders, nothing Windows
/// refuses (its devices' names among them).
fn safe_file_name(name: &str) -> Option<String> {
    let name = Path::new(name.trim()).file_name()?.to_str()?.trim();
    let refused = |c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|kind| stem.strip_prefix(kind).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit() || matches!(n, "¹" | "²" | "³")));
    (!name.is_empty() && name != "." && name != ".." && name.len() <= 200 && !name.ends_with(['.', ' ']) && !name.contains(refused) && !device)
        .then(|| name.to_owned())
}

pub fn command_environment() -> Environment {
    inherited(Platform::current(), env::vars_os().collect())
}

fn inherited(platform: Platform, original: Environment) -> Environment {
    // Windows treats names case-insensitively, including when restoring a
    // user variable shadowed by the launcher. Keep the user's spelling.
    let windows = platform == Platform::Windows;
    let allowed = |key: &std::ffi::OsStr| {
        let mut key = key.to_string_lossy();
        if windows {
            key.to_mut().make_ascii_uppercase();
        }
        !key.starts_with("KUVO_") && !key.starts_with("OPENCODE_")
            && !matches!(key.as_ref(), "BUN_BE_BUN" | "BUN_RUNTIME_TRANSPILER_CACHE_PATH")
    };
    let mut environment = Environment::new();
    let mut restore = Vec::new();
    for (key, value) in original {
        if allowed(&key) {
            environment.insert(key, value);
        } else if let Some((prefix, name)) = key.to_str().and_then(|k| k.split_at_checked("KUVO_OWN_".len()))
            && (prefix == "KUVO_OWN_" || windows && prefix.eq_ignore_ascii_case("KUVO_OWN_"))
            && !name.is_empty() && allowed(name.as_ref())
        {
            restore.push((OsString::from(name), value));
        }
    }
    for (name, value) in restore {
        if windows {
            environment.retain(|key, _| !key.eq_ignore_ascii_case(&name));
        } else {
            environment.remove(&name);
        }
        if !value.is_empty() {
            environment.insert(name, value);
        }
    }
    environment
}

struct Ended {
    output: Zeroizing<Tail>,
    code: Option<i32>,
    timed_out: bool,
    /// Stopped by `cancel` (a Pause, its conversation stopping, or the call cancelled).
    stopped: bool,
}

impl Ended {
    fn answer(mut self, hidden: &[Hidden], seconds: f64, stopped: Option<&str>) -> Answer {
        let text = String::from_utf8_lossy(self.output.0.make_contiguous()).into_owned();
        let masked = mask(text, hidden);
        let tail = utf16_tail(&masked, MOST_OUTPUT);
        let shown = if tail.len() != masked.len() {
            let rest = tail.split_once('\n').map_or(tail, |(_, rest)| rest);
            format!("…{rest}")
        } else {
            masked
        };
        let ended = if let Some(why) = stopped {
            format!("It was stopped: {why}")
        } else if self.timed_out {
            format!("It was stopped after {seconds} seconds.")
        } else {
            format!(
                "It ended with {}.",
                self.code
                    .map_or_else(|| "null".into(), |code| code.to_string())
            )
        };
        let head = if shown.trim().is_empty() {
            "It printed nothing."
        } else {
            shown.trim_end()
        };
        Answer {
            text: format!(
                "{head}\n\n{ended} (Values from the vault are shown as [vault: <item>].)"
            ),
            is_error: stopped.is_some() || self.timed_out || self.code != Some(0),
        }
    }
}

fn utf16_tail(text: &str, maximum: usize) -> &str {
    let mut units = 0;
    for (index, character) in text.char_indices().rev() {
        units += character.len_utf16();
        if units > maximum {
            return &text[index + character.len_utf8()..];
        }
    }
    text
}

fn run(
    mut spawn: Spawn,
    credentials: &[OsString],
    timeout: Duration,
    cancel: &CancellationToken,
) -> io::Result<Ended> {
    let child = spawn.spawn();
    for name in credentials {
        if let Some(value) = spawn.env.remove(name) {
            let mut bytes = value.into_encoded_bytes();
            bytes.zeroize();
        }
    }
    let mut child = child?;
    let joined = Arc::new(Mutex::new(Zeroizing::new(Tail(VecDeque::new()))));
    let read = |pipe: std::io::PipeReader| {
        let joined = joined.clone();
        thread::spawn(move || take_output(pipe, &joined))
    };
    let stdout = read(child.stdout.take().expect("vault command stdout"));
    let stderr = read(child.stderr.take().expect("vault command stderr"));
    let deadline = Instant::now() + timeout;
    let (status, timed_out, stopped) = loop {
        if child.has_exited()? {
            break (child.wait()?, false, false);
        }
        let timed_out = Instant::now() >= deadline;
        if timed_out || cancel.is_cancelled() {
            let status = child.stop(Duration::from_secs(3), |_| {})?;
            break (status, timed_out, !timed_out);
        }
        thread::sleep(Duration::from_millis(10));
    };
    // (A program it started and left running may hold its output open: what came is kept, and
    // the readers are left to end with it.)
    let read_until = Instant::now() + OUTPUT_AFTER;
    while [&stdout, &stderr].iter().any(|reader| !reader.is_finished()) && Instant::now() < read_until {
        thread::sleep(Duration::from_millis(10));
    }
    let output = {
        let mut kept = joined.lock().map_err(|_| io::Error::other("command output is unavailable"))?;
        Zeroizing::new(Tail(std::mem::take(&mut kept.0)))
    };
    Ok(Ended {
        output,
        code: status.code(),
        timed_out,
        stopped,
    })
}

fn take_output(mut pipe: impl Read, joined: &Mutex<Zeroizing<Tail>>) {
    let mut bytes = Zeroizing::new([0; 8192]);
    while let Ok(count) = pipe.read(bytes.as_mut()) {
        if count == 0 {
            break;
        }
        let Ok(mut kept) = joined.lock() else { break };
        let kept = &mut kept.0;
        let over = (kept.len() + count).saturating_sub(MOST_KEPT);
        for byte in kept.range_mut(..over) {
            byte.zeroize();
        }
        kept.drain(..over);
        kept.extend(&bytes[..count]);
    }
}

struct Tail(VecDeque<u8>);

impl Zeroize for Tail {
    fn zeroize(&mut self) {
        let (start, end) = self.0.as_mut_slices();
        start.zeroize();
        end.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_commands_inherit_only_user_variables_in_any_case() {
        let original: Environment = [
            ("Kuvo_Test", "a"), ("OpenCode_Test", "b"), ("bun_be_bun", "c"),
            ("KUVO_OWN_Opencode_Other", "d"), ("Xdg_Data_Home", "e"),
            ("KuVo_Own_XDG_DATA_HOME", "f"), ("Path", "g"),
            ("npm_config_cache", "h"), ("KUVO_OWN_NPM_CONFIG_CACHE", ""),
        ].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        let windows = inherited(Platform::Windows, original.clone());
        assert_eq!(windows, Environment::from([
            ("XDG_DATA_HOME".into(), "f".into()), ("Path".into(), "g".into()),
        ]));
        let unix = inherited(Platform::Linux, original);
        assert!(unix.contains_key(std::ffi::OsStr::new("Kuvo_Test")));
        assert!(unix.contains_key(std::ffi::OsStr::new("OpenCode_Test")));
        assert!(unix.contains_key(std::ffi::OsStr::new("npm_config_cache")));
    }

    /// #5655: a copy keeps its file's own name where every system takes it, else a plain one.
    #[test]
    fn a_copy_keeps_its_own_name_where_every_system_takes_it() {
        assert_eq!(safe_file_name("service-account.json").as_deref(), Some("service-account.json"));
        assert_eq!(safe_file_name("Deploy notes").as_deref(), Some("Deploy notes"));
        assert_eq!(safe_file_name("console.log").as_deref(), Some("console.log"));
        assert_eq!(safe_file_name("../../etc/passwd").as_deref(), Some("passwd"));
        for refused in ["", ".", "..", "a:b", "what?", "name.", "line\nbreak", "CON", "nul.json", "Aux.txt", "com1", "LPT9.log"] {
            assert_eq!(safe_file_name(refused), None, "{refused:?}");
        }
    }
}
