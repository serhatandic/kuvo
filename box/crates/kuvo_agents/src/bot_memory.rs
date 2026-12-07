//! A bot's one memory, the same with every agent: its `MEMORY.md`, put into its conversation's
//! instructions, and its `memory/` folder for details.
//!
//! What a conversation was given is kept with it (`kuvoMemory` in its `agent.json`), so its
//! instructions stay as they were while it goes on: the bot's own edits are in its conversation
//! already, and a prompt that doesn't change keeps the agent's cache. `MEMORY.md` is given again as
//! it is now when the conversation starts, once it's summarised, on another computer and with
//! another agent. An edit made between its turns (by the user, by hand or from another computer)
//! is said once, with its next message.
//!
//! Once per bot, what Claude Code saved for it on its own is brought into `memory/`
//! (`bring_over`).

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// How much of `MEMORY.md` a conversation is given.
pub const LIMIT: usize = 8 * 1024;
/// What a conversation was given of its bot's memory, in its `agent.json`.
pub(crate) const STATE: &str = "kuvoMemory";
/// In a bot's folder once what Claude Code saved for it was brought into `memory/`.
pub const BROUGHT: &str = "memory-brought";
/// In a bot's folder while it's still to be asked, once, to sort what was brought over.
pub const SORT: &str = "memory-sort";
/// The list of what was brought over, in `memory/`.
pub const LIST: &str = "claude-code.md";

/// Kuvo Code's words for a bot's memory (`memoryWords` in `bot-words.json`).
#[derive(Clone, Debug)]
pub struct Words {
    loaded: String,
    cut: String,
    changed: String,
    list: String,
    pointer: String,
    sort: String,
}

impl Words {
    /// The words this box carries; none where they're missing.
    pub fn read(home: &Path) -> Option<Self> {
        let file = kuvo_store::home::carried(home, "bot-words.json");
        let words: Value = serde_json::from_str(&kuvo_store::files::text_of(&file)?).ok()?;
        let words = words.get("memoryWords")?;
        let word = |key: &str| words.get(key)?.as_str().map(str::to_owned);
        Some(Self {
            loaded: word("loaded")?,
            cut: word("cut")?,
            changed: word("changed")?,
            list: word("list")?,
            pointer: word("pointer")?,
            sort: word("sort")?,
        })
    }
}

fn plain_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_file())
}

fn plain_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

fn bot_id(id: &str) -> bool {
    id.strip_prefix("bot_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// The folder of the bot whose conversation `session` is (its header's `kuvo.bot`, and the
/// conversation its folder names); none for any other conversation.
pub(crate) fn bot_folder(home: &Path, session: &str, header: &Map<String, Value>) -> Option<PathBuf> {
    let id = header.get("metadata")?.get("kuvo")?.get("bot")?.as_str()?;
    if !bot_id(id) {
        return None;
    }
    let folder = home.join("bots").join(id);
    let named = kuvo_store::files::text_of(&folder.join("session"))?;
    (named.trim() == session && plain_folder(&folder)).then_some(folder)
}

/// Which computer and home a conversation is given its memory on.
pub(crate) fn place(home: &Path) -> String {
    let machine = kuvo_store::files::text_of(&home.join("machine-id")).unwrap_or_default();
    format!("{}|{}", machine.trim(), home.display())
}

/// A bot's `MEMORY.md` as it is now (read through a link: it's only read here).
fn memory_now(folder: &Path) -> String {
    let file = folder.join("MEMORY.md");
    if !fs::metadata(&file).is_ok_and(|meta| meta.is_file()) {
        return String::new();
    }
    kuvo_store::files::text_of(&file).unwrap_or_default()
}

/// `text` cut to `LIMIT` at a line's end, and whether it was cut.
pub fn cut(text: &str) -> (&str, bool) {
    if text.len() <= LIMIT {
        return (text, false);
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let at = text[..end].rfind('\n').map_or(end, |at| at + 1);
    (&text[..at], true)
}

fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The memory as a conversation is given it: `lead`, then the text (cut where it's long).
fn shown(words: &Words, folder: &Path, lead: &str, text: &str) -> String {
    let file = folder.join("MEMORY.md").display().to_string();
    let (body, cut) = cut(text);
    let mut out = format!(
        "{}\n\n<memory>\n{}\n</memory>",
        lead.replace("⟦file⟧", &file),
        body.trim_end()
    );
    if cut {
        out.push_str("\n\n");
        out.push_str(&words.cut.replace("⟦limit⟧", &format!("{} KB", LIMIT / 1024)));
    }
    out
}

/// The memory a conversation keeps in its instructions (`agent.json`), if it's a bot's.
pub(crate) fn told(agent: &Map<String, Value>) -> Option<&str> {
    agent
        .get(STATE)?
        .get("told")?
        .as_str()
        .filter(|text| !text.is_empty())
}

/// A turn of a bot's conversation, as it starts.
pub(crate) struct Start<'a> {
    pub folder: &'a Path,
    /// The agent it runs on (Claude Code, Codex…), whichever account.
    pub agent: &'a str,
    pub place: &'a str,
    /// A message of the user's (or a wake-up, or a group chat's): what changed is said with it.
    pub prompt: bool,
}

/// As a turn of a bot's conversation starts (`agent` its `agent.json`): what it's given of its
/// memory brought up to date, and what's to be said ahead of its message. Whether `agent` changed.
pub(crate) fn at_start(
    agent: &mut Map<String, Value>,
    words: &Words,
    start: &Start<'_>,
) -> (bool, Option<String>) {
    let text = memory_now(start.folder);
    let now = digest(&text);
    let before = agent
        .get(STATE)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let field = |key: &str| before.get(key).and_then(Value::as_str);
    let mut state = before.clone();
    let mut said = Vec::new();
    // Given again as it starts, once it's summarised, on another computer, with another agent.
    let renew = field("told").is_none()
        || field("agent") != Some(start.agent)
        || field("place") != Some(start.place)
        || before.get("summary") != before.get("summaryTold");
    if renew {
        state.insert("told".into(), shown(words, start.folder, &words.loaded, &text).into());
        state.insert("seen".into(), now.into());
        state.insert("agent".into(), start.agent.into());
        state.insert("place".into(), start.place.into());
        match before.get("summary") {
            Some(summary) => state.insert("summaryTold".into(), summary.clone()),
            None => state.remove("summaryTold"),
        };
        state.remove("outside");
        state.remove("telling");
    } else if field("seen") != Some(now.as_str()) {
        if start.prompt {
            // (Taken as seen once its turn went: one that failed says it again with the next.)
            said.push(shown(words, start.folder, &words.changed, &text));
            state.insert("telling".into(), true.into());
            state.remove("outside");
        } else {
            // (Said with the next message; this turn's end doesn't take it as the bot's own.)
            state.insert("outside".into(), true.into());
        }
    }
    if start.prompt && plain_file(&start.folder.join(SORT)) {
        said.push(words.sort.replace("⟦folder⟧", &start.folder.display().to_string()));
        state.insert("asking".into(), true.into());
    }
    let changed = state != before;
    if changed {
        agent.insert(STATE.into(), Value::Object(state));
    }
    let note = (!said.is_empty())
        .then(|| format!("<system-reminder>\n{}\n</system-reminder>", said.join("\n\n")));
    (changed, note)
}

/// As a turn of a bot's conversation ends: what's in `MEMORY.md` now is what the bot knows (its
/// own edits are in its conversation), unless it changed outside it before this turn, or this
/// turn, which was to say a change, `failed`; and the ask to sort what was brought over, made,
/// unless it failed. Whether `agent` changed.
pub(crate) fn at_end(agent: &mut Map<String, Value>, folder: &Path, failed: bool) -> io::Result<bool> {
    let Some(state) = agent.get_mut(STATE).and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let before = state.clone();
    let telling = state.remove("telling").is_some();
    if state.get("outside") != Some(&Value::Bool(true)) && !(telling && failed) {
        state.insert("seen".into(), digest(&memory_now(folder)).into());
    }
    if state.remove("asking").is_some() && !failed {
        let flag = folder.join(SORT);
        if flag.symlink_metadata().is_ok() {
            kuvo_store::files::remove_file_synced(&flag)?;
        }
    }
    Ok(*state != before)
}

/// A summary of the conversation written (`id`, its row): its memory is given again next turn.
pub(crate) fn summarised(agent: &mut Map<String, Value>, id: &str) -> bool {
    let Some(state) = agent.get_mut(STATE).and_then(Value::as_object_mut) else {
        return false;
    };
    if state.get("summary").and_then(Value::as_str) == Some(id) {
        return false;
    }
    state.insert("summary".into(), id.into());
    true
}

// --- Bringing over what Claude Code saved ---

/// The folders Claude Code keeps its settings in here: your own, and each of its accounts in
/// Kuvo Code (those removed too, while their folders are there).
pub fn claude_homes(home: &Path) -> Vec<PathBuf> {
    let mut homes = BTreeSet::new();
    if let Some(own) = crate::claude::personal_config_home(home) {
        homes.insert(own);
    }
    let accounts = kuvo_store::home::Home::new(home.to_owned())
        .map(|home| crate::accounts::Accounts::for_home(&home));
    for (accounts, account) in accounts
        .iter()
        .flat_map(|accounts| accounts.read().unwrap_or_default().into_iter().map(move |account| (accounts, account)))
    {
        if account.kind == crate::accounts::AgentKind::Claude
            && let Some(folder) = accounts.home(&account)
        {
            homes.insert(folder);
        }
    }
    let kept = home.join("agents/claude/accounts");
    for name in kuvo_store::files::list_of(&kept) {
        let folder = kept.join(name);
        if plain_folder(&folder) {
            homes.insert(folder);
        }
    }
    homes.into_iter().collect()
}

/// Claude Code's name for a folder's projects entry.
fn project_slug(directory: &Path) -> String {
    directory
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The lines of a list of memories that name them (not its headings or blank lines).
fn entries(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && !line.starts_with("# "))
}

/// A file's text, or why it can't be read whole (never taken as empty).
fn read_text(path: &Path) -> io::Result<String> {
    String::from_utf8(fs::read(path)?).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, format!("{} isn't text", path.display()))
    })
}

/// A file of memories put in `memory/` as `name`, or beside it where `name` holds something
/// else: the name it has there, and whether it was put there now.
fn place_file(
    memory: &Path,
    name: &str,
    bytes: &[u8],
    step: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<(String, bool)> {
    let holds = |name: &str| {
        let path = memory.join(name);
        plain_file(&path) && fs::read(&path).ok().as_deref() == Some(bytes)
    };
    let free = |name: &str| memory.join(name).symlink_metadata().is_err();
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 => (&name[..at], &name[at..]),
        _ => (name, ""),
    };
    let digest = &hex::encode(Sha256::digest(bytes))[..8];
    // (Its own name, else beside it by its contents' digest: the same name each time.)
    let mut names = Vec::new();
    if name != LIST {
        names.push(name.to_owned());
    }
    names.push(format!("{stem}-{digest}{extension}"));
    names.extend((2..100).map(|n| format!("{stem}-{digest}-{n}{extension}")));
    for candidate in names {
        if holds(&candidate) {
            return Ok((candidate, false));
        }
        if free(&candidate) {
            step()?;
            kuvo_store::files::write_new(&memory.join(&candidate), bytes)?;
            return Ok((candidate, true));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} has no free name for {name}", memory.display()),
    ))
}

/// The marker a bot's folder gets once what Claude Code saved for it was brought over: as the box
/// starts (`FIRST`), and again as its first turn after that starts (`AGAIN`), for what a Claude
/// Code taken up from before the update saved meanwhile. A bot made since has `AGAIN`.
const FIRST: &str = "1";
pub const AGAIN: &str = "2";

fn brought_mark(folder: &Path) -> Option<String> {
    let mark = folder.join(BROUGHT);
    mark.symlink_metadata()
        .is_ok()
        .then(|| kuvo_store::files::text_of(&mark).unwrap_or_default().trim().to_owned())
}

/// What Claude Code saved for the bot `id` brought into its `memory/`, once (and `again`, as its
/// first turn starts): the files it kept there itself (as Kuvo Code's earlier box had it) and in
/// its folder for the bot's workspace in each of `claude` (`claude_homes`). Two files of one name
/// and different contents are both kept; its lists of them become one (`memory/claude-code.md`),
/// named in `MEMORY.md`, and the earlier box's list is kept word for word beside it; and the bot is
/// asked once, with its next message, to sort them. Nothing in `claude` is changed, and links
/// aren't followed. A file that can't be read stops it for this bot, changing nothing more. Each
/// step is whole or not done (`step` before each), and doing it again after any of them ends the
/// same, without a second copy of anything. Whether anything was brought.
pub fn bring_over(
    home: &Path,
    id: &str,
    claude: &[PathBuf],
    again: bool,
    step: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<bool> {
    let folder = home.join("bots").join(id);
    let moving = kuvo_store::files::text_of(&folder.join("paused"))
        .is_some_and(|paused| paused.trim().starts_with("moving"));
    let mark = brought_mark(&folder);
    let due = if again { mark.as_deref() == Some(FIRST) } else { mark.is_none() };
    if !bot_id(id)
        || !plain_folder(&folder)
        || !plain_file(&folder.join("bot.json"))
        || !due
        || moving
    {
        return Ok(false);
    }
    let words = Words::read(home).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "Kuvo Code's words for bots are missing.")
    })?;
    let memory = folder.join("memory");
    match memory.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} isn't a folder", memory.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            step()?;
            fs::create_dir(&memory)?;
            kuvo_store::files::sync_folder_through(&folder, &folder)?;
        }
        Err(error) => return Err(error),
    }
    let mut changed = false;
    let mut listed: Vec<String> = Vec::new();
    let add = |line: &str, listed: &mut Vec<String>| {
        if !listed.iter().any(|kept| kept == line) {
            listed.push(line.to_owned());
        }
    };
    // Claude Code's own list in the bot's folder, from when it kept its memory there: its lines in
    // the one list, and itself word for word beside it.
    let former = memory.join("MEMORY.md");
    if plain_file(&former) {
        let text = read_text(&former)?;
        let (kept, new) = place_file(&memory, "claude-code-earlier.md", text.as_bytes(), step)?;
        changed |= new;
        for line in entries(&text) {
            add(line, &mut listed);
        }
        add(&format!("- [Its earlier list, as it was]({kept})"), &mut listed);
    }
    let slug = project_slug(&folder.join("workspace"));
    let mut sources: Vec<&PathBuf> = claude.iter().collect();
    sources.sort();
    sources.dedup();
    for claude in sources {
        let project = claude.join("projects").join(&slug);
        let source = project.join("memory");
        if !plain_folder(&project) || !plain_folder(&source) {
            continue;
        }
        let mut names: Vec<String> = kuvo_store::files::list_checked(&source)?
            .into_iter()
            .filter_map(|name| name.into_string().ok())
            .filter(|name| name != "MEMORY.md" && !name.starts_with('.'))
            .filter(|name| plain_file(&source.join(name)))
            .collect();
        names.sort();
        let mut placed = Vec::new();
        for name in names {
            let bytes = fs::read(source.join(&name))?;
            let (kept, new) = place_file(&memory, &name, &bytes, step)?;
            changed |= new;
            placed.push((name, kept));
        }
        let list = source.join("MEMORY.md");
        let text = if plain_file(&list) { read_text(&list)? } else { String::new() };
        for line in entries(&text) {
            let mut line = line.to_owned();
            for (name, kept) in placed.iter().filter(|(name, kept)| name != kept) {
                line = line.replace(&format!("({name})"), &format!("({kept})"));
            }
            add(&line, &mut listed);
        }
        for (_, kept) in &placed {
            if !listed.iter().any(|line| line.contains(&format!("({kept})"))) {
                add(&format!("- [{kept}]({kept})"), &mut listed);
            }
        }
    }
    let list = memory.join(LIST);
    let header: Vec<&str> = words.list.lines().collect();
    let mut kept: Vec<String> = Vec::new();
    if plain_file(&list) {
        let text = read_text(&list)?;
        if text.lines().next() == header.first().copied() {
            kept = text
                .lines()
                .map(str::trim_end)
                .filter(|line| !line.trim().is_empty() && !header.contains(line))
                .map(str::to_owned)
                .collect();
        } else {
            // (A file of the bot's own by that name stays, beside it.)
            changed |= place_file(&memory, LIST, text.as_bytes(), step)?.1;
        }
    } else if list.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} isn't a file", list.display()),
        ));
    }
    let mut all = kept.clone();
    for line in &listed {
        if !all.contains(line) {
            all.push(line.clone());
        }
    }
    let brought = !all.is_empty();
    if brought && (all != kept || !plain_file(&list)) {
        let text = format!("{}\n\n{}\n", words.list.trim_end(), all.join("\n"));
        step()?;
        kuvo_store::files::write_atomic(&list, text.as_bytes())?;
        changed |= all != kept;
    }
    if brought {
        let main = folder.join("MEMORY.md");
        let pointer = format!("memory/{LIST}");
        // (Read whole, or not written: never what's there taken as empty.)
        let text = if plain_file(&main) { Some(read_text(&main)?) } else { None };
        let free = main.symlink_metadata().is_err();
        if (free || text.is_some()) && !text.as_deref().unwrap_or_default().contains(&pointer) {
            let text = text.unwrap_or_default();
            let text = if text.trim().is_empty() {
                format!("{}\n", words.pointer)
            } else {
                format!("{}\n\n{}\n", text.trim_end(), words.pointer)
            };
            step()?;
            kuvo_store::files::write_atomic(&main, text.as_bytes())?;
            changed = true;
        }
        // (Asked the first time anything is brought, and again only for what's new.)
        if (changed || !again) && !plain_file(&folder.join(SORT)) {
            step()?;
            kuvo_store::files::write_atomic(&folder.join(SORT), b"")?;
        }
    }
    // (Its lines are in the one list now, and it's word for word beside it.)
    if plain_file(&former) {
        step()?;
        kuvo_store::files::remove_file_synced(&former)?;
    }
    step()?;
    let mark = if again { AGAIN } else { FIRST };
    kuvo_store::files::write_atomic(&folder.join(BROUGHT), format!("{mark}\n").as_bytes())?;
    Ok(brought)
}

/// `bring_over` for every bot here, as the box starts: before it runs any, and before any moves.
pub fn bring_over_all(home: &Path) {
    let bots = home.join("bots");
    let claude = claude_homes(home);
    for name in kuvo_store::files::list_of(&bots) {
        let Some(id) = name.to_str().filter(|id| bot_id(id)) else {
            continue;
        };
        if let Err(error) = bring_over(home, id, &claude, false, &mut || Ok(())) {
            eprintln!("Kuvo could not bring {id}'s earlier memories into its memory: {error}");
        }
    }
}

/// `bring_over` again for the bot in `folder` as its first turn after the update starts: what a
/// Claude Code taken up from before it (its own memory still on) saved meanwhile.
pub(crate) fn bring_over_again(home: &Path, folder: &Path) {
    let Some(id) = folder.file_name().and_then(|id| id.to_str()) else {
        return;
    };
    if brought_mark(folder).as_deref() != Some(FIRST) {
        return;
    }
    if let Err(error) = bring_over(home, id, &claude_homes(home), true, &mut || Ok(())) {
        eprintln!("Kuvo could not bring {id}'s earlier memories into its memory: {error}");
    }
}

#[cfg(test)]
mod tests;
