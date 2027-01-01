//! list_sessions, for the caller's sessions here and on your other computers, and
//! make_project: a new project, made once the user allows it (at once for a bot they said Always
//! to). It, and use_limit_reset, ask and return: the answer comes as a message (`session_asks`).

use std::path::Path;

use kuvo_engine::BotEngine;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    Caller, Said,
    calls::{RowsThere, name_of},
    listing::{DAY_MS, Laid, Page, Wanted, search_finds, some},
    refused, said,
};
use crate::work::{
    Work,
    asks::{folder_name, project_place},
    projects::{cloneable, named_place, shown_path, taken},
    session_asks::{is_reset, reset_prefix},
};

/// A count as the app writes it, with commas.
pub(super) fn counted(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// How long ago `at` was, in words.
fn ago(at: i64, now: i64) -> String {
    let minutes = ((now - at).max(0) as f64 / 60_000.0).round() as i64;
    if minutes < 2 {
        return "a minute ago".into();
    }
    if minutes < 90 {
        return format!("{minutes} minutes ago");
    }
    let hours = (minutes as f64 / 60.0).round() as i64;
    if hours < 36 {
        return format!("{hours} hours ago");
    }
    format!("{} days ago", (hours as f64 / 24.0).round() as i64)
}

/// When a session was last active, as its row says (milliseconds): else when it began.
fn active_of(row: &Value) -> Option<i64> {
    let at = row["active"].as_f64().or_else(|| row["started"].as_f64());
    at.map(|at| at as i64)
}

/// How list_sessions weighs a session by default: whether it matters now (at work, asking,
/// stopped at a usage limit or on an error, still running something, or active in the last day),
/// and whether it's said whole, with its last reply (all of those but an error over a day old).
fn weigh(row: &Value, now: i64) -> (bool, bool) {
    let state = row["state"].as_str().unwrap_or_default();
    let left = row["leftRunning"].as_array().is_some_and(|left| !left.is_empty());
    let live = left || matches!(state, "working" | "asking" | "waiting" | "limit");
    let recent = active_of(row).is_some_and(|at| at >= now - DAY_MS);
    (live || recent || state == "failed", live || recent)
}

/// Whether `wanted` lists a session, and then whether it's said whole.
fn listed(wanted: &Wanted, row: &Value, now: i64) -> Option<bool> {
    let (matters, whole) = weigh(row, now);
    let kept = match &wanted.search {
        Some(search) => search_finds(search, row),
        None => wanted.all || matters,
    };
    kept.then_some(whole)
}

impl Work {
    /// Where a session works, in words.
    fn place_words(&self, row: &Value) -> String {
        if let Some(project) = row["project"].as_str() {
            return format!("in {project}");
        }
        let folder = row["folder"].as_str().unwrap_or_default();
        if Path::new(folder) == self.home.join("chats") {
            return "in the chats".into();
        }
        let base = Path::new(folder)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        format!(
            "in {}",
            base.filter(|base| !base.is_empty())
                .as_deref()
                .unwrap_or(folder)
        )
    }

    /// Where a session stands, in words.
    fn state_words(row: &Value) -> String {
        let text = |field: &str| row[field].as_str().unwrap_or_default();
        let left = row["leftRunning"].as_array().into_iter().flatten();
        let left: Vec<&str> = left.filter_map(Value::as_str).collect();
        match text("state") {
            "asking" => {
                let id = row["askID"]
                    .as_str()
                    .map(|id| format!(" (ask {id})"))
                    .unwrap_or_default();
                // A question, whole: every part, its choices, and how to answer it.
                match text("asks").strip_prefix("Asks: ") {
                    Some(question) => format!("asks{id}: {question}"),
                    None => {
                        let asks = text("asks");
                        let asks = asks.strip_prefix("Wants to ").unwrap_or(asks);
                        let (first, rest) = asks.split_at(asks.find("\n(ask ").unwrap_or(asks.len()));
                        let first = first.strip_suffix('.').unwrap_or(first);
                        format!("asks to {first}{id}{rest}")
                    }
                }
            }
            "limit" => format!("stopped at a usage limit: {}", text("limit")),
            "waiting" if !left.is_empty() => format!("waiting for a command ({})", left.join(", ")),
            "waiting" => "waiting for a command".to_owned(),
            "finished" if !left.is_empty() => {
                format!("finished (still running: {})", left.join(", "))
            }
            "working" if !left.is_empty() => {
                format!("working (and left running: {})", left.join(", "))
            }
            state => state.to_owned(),
        }
    }

    /// One older session in a short line, as list_sessions says it beside those that matter now:
    /// where it stands and when it was last active, without its last reply.
    fn short_line(&self, row: &Value, now: i64) -> String {
        let text = |field: &str| row[field].as_str().unwrap_or_default();
        let when = active_of(row)
            .filter(|at| *at > 0)
            .map(|at| format!(", last active {}", ago(at, now)))
            .unwrap_or_default();
        format!(
            "- {} (address {}), {}: {}{when}",
            text("title"),
            text("session"),
            self.place_words(row),
            Self::state_words(row)
        )
    }

    /// One session in a line (and its last reply under it), as list_sessions says it.
    fn row_line(&self, row: &Value) -> String {
        let text = |field: &str| row[field].as_str().unwrap_or_default();
        let model = &row["model"];
        let model = match (model["providerID"].as_str(), model["id"].as_str()) {
            (Some(provider), Some(id)) => {
                let variant = model["variant"]
                    .as_str()
                    .filter(|variant| !variant.is_empty());
                let variant = variant
                    .map(|variant| format!(" ({variant})"))
                    .unwrap_or_default();
                format!(" · {provider}/{id}{variant}")
            }
            _ => String::new(),
        };
        let state = Self::state_words(row);
        let under = if row["depth"].as_u64().unwrap_or(1) > 1 {
            format!(", started by {}", text("startedBy"))
        } else {
            String::new()
        };
        let reply = match row["lastReply"].as_str() {
            Some(reply) if !reply.is_empty() && text("state") != "asking" => {
                let head = if row["replyBeforeStop"] == true {
                    "Last reply, from its turn that ended before it was stopped"
                } else {
                    "Last reply"
                };
                format!("\n  {head}: {reply}")
            }
            _ => String::new(),
        };
        let context = &row["context"];
        let held = if let Some(used) = context["used"].as_u64() {
            format!(" · {} tokens in context now", counted(used))
        } else if context.is_object() {
            " · just summarized, context size known after its next step".into()
        } else {
            String::new()
        };
        let tokens = row["tokens"].as_u64().filter(|tokens| *tokens > 0);
        let tokens = tokens
            .map(|tokens| format!(" · {} tokens used in total", counted(tokens)))
            .unwrap_or_default();
        format!(
            "- {} (address {}), {}: {state}{model}{under}{held}{tokens}{reply}",
            text("title"),
            text("session"),
            self.place_words(row)
        )
    }

    /// A session as list_sessions says it, whole or in a short line, and how long it counts as on
    /// its page (a short one as if just active: pages don't move as the time since grows).
    fn line_and_size(&self, row: &Value, whole: bool, now: i64) -> (String, usize) {
        if whole {
            let line = self.row_line(row);
            let size = line.len();
            return (line, size);
        }
        let size = self.short_line(row, active_of(row).unwrap_or(now)).len();
        (self.short_line(row, now), size)
    }

    /// The sessions here of `lead`, which lives on another computer, on the page of its
    /// list_sessions that computer is making: laid out after the rows it has before them (`after`),
    /// so a page goes on from one computer to the next, and only that page's rows are told. Why
    /// not where `args` don't fit; none where they can't be read now.
    pub(crate) async fn page_for_lead(
        &self,
        engine: &BotEngine,
        lead: &str,
        args: &Map<String, Value>,
    ) -> Option<Result<String, String>> {
        let wanted = match Wanted::of(args) {
            Ok(wanted) => wanted,
            Err(why) => return Some(Err(why)),
        };
        let after = args.get("after").map(Laid::deserialize);
        let after = after.and_then(Result::ok).unwrap_or_default();
        let now = kuvo_store::now_ms();
        let live = self.now(engine).await;
        let mut page = Page::new(wanted.page, after);
        for (data, row) in self.brief_rows(engine, lead, &live).await? {
            let Some(whole) = listed(&wanted, &row, now) else {
                page.pass();
                continue;
            };
            let row = if whole { self.full_row(engine, &data, &live).await } else { row };
            page.put_row(row, whole, |row| self.line_and_size(row, whole, now).1);
        }
        Some(Ok(page.answer()))
    }

    /// list_sessions: the caller's sessions here, then those on each other computer (live, or as
    /// of when it last told). By default those that matter now, and a line for the rest; every one
    /// with `all`, those a search finds with `search`; a page at a time. The other computers
    /// are asked at once, each for its rows on that page, which go on from where those here end:
    /// one that doesn't answer holds up no other, and moves none of its rows.
    pub(super) async fn list_sessions_tool(
        &self,
        engine: &BotEngine,
        caller: &Caller,
        args: &Map<String, Value>,
    ) -> Said {
        let wanted = match Wanted::of(args) {
            Ok(wanted) => wanted,
            Err(why) => return refused(why),
        };
        let now = kuvo_store::now_ms();
        let live = self.now(engine).await;
        let here = self.brief_rows(engine, &caller.session, &live).await;
        let mut page = Page::new(wanted.page, Laid::default());
        for (data, row) in here.iter().flatten() {
            // (Its last reply and context read only for one said whole.)
            let (line, size) = match listed(&wanted, row, now) {
                Some(true) => self.line_and_size(&self.full_row(engine, data, &live).await, true, now),
                Some(false) => self.line_and_size(row, false, now),
                None => {
                    page.pass();
                    continue;
                }
            };
            page.put((None, line), size, 0);
        }
        let (peers, kept) = self.peers_with_rows(caller).await;
        let asked = peers
            .iter()
            .map(|peer| self.rows_there(peer, &kept, caller, wanted.there(page.laid())));
        let answers = futures_util::future::join_all(asked).await;
        let after = page.laid();
        let mut there: Vec<RowsThere> = Vec::new();
        // (Which computers didn't answer, and what a list of every one, or a search, couldn't look
        // through.)
        let through = wanted.all || wanted.search.is_some();
        let mut unseen = Vec::new();
        for (peer, each) in peers.iter().zip(answers) {
            let Some(each) = each else {
                let name = name_of(peer);
                if self.standby_copy(peer).is_some() {
                    unseen.push(format!("{name} is on standby. No session list is kept here."));
                } else {
                    unseen.push(format!("{name} isn't answering, so your sessions there aren't listed."));
                }
                continue;
            };
            let (at, name) = (Some(there.len()), &each.name);
            if let Some(told) = each.paged {
                let lines = each.rows.iter().map(|row| {
                    let whole = row["short"] != true;
                    (at, self.line_and_size(row, whole, now).0)
                });
                page.take(told, lines);
            } else {
                let mut latest = Page::new(wanted.page, after);
                for row in &each.rows {
                    match listed(&wanted, row, now) {
                        Some(whole) => {
                            let (line, size) = self.line_and_size(row, whole, now);
                            latest.put((at, line), size, 0);
                        }
                        None => latest.pass(),
                    }
                }
                let (told, items) = latest.told();
                let nothing = items.is_empty();
                page.take(told, items);
                match &each.away {
                    Some(_) if each.standby => unseen.push(format!("{name} is on standby. Only sessions kept here are included.")),
                    Some(_) if through => unseen.push(format!("{name} isn't answering, so only the latest sessions it told of are looked through: there may be older ones.")),
                    // (Its rows say it, where any are listed.)
                    Some(away) if nothing => unseen.push(format!("{name} isn't answering ({away}): nothing it last told of is on this page, and what's new there isn't known.")),
                    None if through => unseen.push(format!("{name} runs an older version of Kuvo that lists only recent sessions. It updates automatically.")),
                    _ => {}
                }
            }
            there.push(each);
        }
        let here_name = self.settings.here();
        let unread = here.is_none().then(|| {
            format!("Your sessions on {here_name} can't be read right now: try again shortly.")
        });
        if page.count == 0 {
            return match unread {
                Some(unread) => refused(unread),
                None if !unseen.is_empty() => said(format!(
                    "No sessions of yours are known now.\n{}",
                    unseen.join("\n")
                )),
                None => said(
                    "You haven't started any sessions (or they're archived). Start one with start_session.",
                ),
            };
        }
        let (pages, older) = (page.pages(), page.older);
        if wanted.page > pages {
            let mut why = vec![format!(
                "There's no page {} of this list: it has {}.",
                wanted.page,
                some(pages, "page", "pages")
            )];
            why.extend(unseen);
            return refused(why.join("\n"));
        }
        let page = page.items;
        let mut parts = Vec::new();
        if page.is_empty() {
            parts.push(match &wanted.search {
                Some(search) => format!(
                    "None of your sessions has {} in its title, address, project or folder.",
                    Value::from(search.as_str())
                ),
                None => {
                    "None of your sessions is at work, asking, stopped on an error or active in the last day."
                        .into()
                }
            });
        }
        let others = there
            .iter()
            .any(|each| !each.rows.is_empty() || each.paged.is_some_and(|told| told.count > 0));
        let mut at_start = 0;
        while at_start < page.len() {
            let at = page[at_start].0;
            let run = page[at_start..].iter().take_while(|(each, _)| *each == at).count();
            let lines: Vec<&str> = page[at_start..at_start + run]
                .iter()
                .map(|(_, line)| line.as_str())
                .collect();
            at_start += run;
            let head = match at.map(|at| &there[at]) {
                None if others => format!("Your sessions on {here_name}, the latest first:"),
                None => "Your sessions, the latest first:".into(),
                Some(each) => {
                    let name = &each.name;
                    match &each.away {
                        Some(_) if each.standby => format!("On {name}, on standby. Showing the last sessions kept here."),
                        Some(away) => {
                            let when = each
                                .as_of
                                .map_or_else(|| "when it last told".into(), |at| ago(at, now));
                            format!(
                                "On {name}, as of {when}. {name} isn't answering ({away}): what it asks waits, and a stop or an answer you give is kept and done when it's back."
                            )
                        }
                        None => format!("On {name}, the latest first:"),
                    }
                }
            };
            parts.push(format!("{head}\n{}", lines.join("\n")));
        }
        let mut after = Vec::new();
        if let Some(unread) = unread {
            after.push(unread);
        }
        after.extend(unseen);
        if wanted.page < pages {
            after.push(format!(
                "That's page {} of {pages}: list_sessions with {} gives the next.",
                wanted.page,
                wanted.again(wanted.page + 1)
            ));
        } else if pages > 1 {
            after.push(format!("That's the last page, {pages} of {pages}."));
        }
        if wanted.search.is_none() && !wanted.all && older > 0 {
            after.push(format!(
                "{} not listed: finished, stopped or idle, and last active over a day ago. list_sessions with all: true lists every one; with search: and words from its title (or its address), it finds one.",
                some(older, "older session is", "older sessions are")
            ));
        }
        if !after.is_empty() {
            parts.push(after.join("\n"));
        }
        said(parts.join("\n\n"))
    }

    /// Whether the user said Always to `action` for the bot `bot`.
    fn bot_allows(&self, bot: &str, action: &str) -> bool {
        let here = crate::bots::here::BotHere::read(&self.bots, bot);
        here.is_some_and(|here| {
            let allowed = here
                .described
                .get("work")
                .and_then(|work| work["allowed"].as_array().cloned());
            allowed.unwrap_or_default().contains(&json!(action))
        })
    }

    /// make_project: a new project, in the projects folder the user picked (or the folder named
    /// for it), made once they allow it. It asks and returns: the conversation is told when they
    /// answer.
    pub async fn make_project_tool(&self, caller: &Caller, args: &Map<String, Value>, access: &kuvo_services::tool_access::ToolAccess) -> Said {
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let Some(name) = text("name") else {
            return refused("Say what it's called (name).");
        };
        if folder_name(name).is_none() {
            return refused(format!(
                "{name} can't be a folder's name: use letters or numbers."
            ));
        }
        let clone = text("clone");
        if let Some(clone) = clone.filter(|clone| !cloneable(clone)) {
            return refused(format!(
                "{clone} isn't a repository address git can clone: give an https or ssh one."
            ));
        }
        let account = self.settings.account();
        let named = match text("folder") {
            Some(folder) => match named_place(Some(folder), account) {
                Ok(folder) => Some(folder),
                Err((_, why)) => return refused(why),
            },
            None => None,
        };
        // What would fail anyway isn't asked.
        let root = match self.settings.projects_folder() {
            Ok(root) => root,
            Err((_, why)) => return refused(why),
        };
        let place = named
            .clone()
            .or_else(|| project_place(name, root.as_deref()));
        let action = if clone.is_some() { "cloneProject" } else { "makeProject" };
        let automatic = caller.bot.as_ref().is_some_and(|bot| self.bot_allows(&bot.id, action)) && place.is_some();
        // Otherwise the existing project card asks for exactly this step.
        let access = if automatic { access.clone() } else { access.clone().confirmed() };
        if let Some(address) = clone && let Err(why) = access.website(address).await { return refused(why); }
        if let Some(place) = &place {
            if let Err(why) = access.folder(place).await { return refused(why); }
            if let Err(why) = access.files("edit", std::slice::from_ref(place)).await { return refused(why); }
        }
        if let Some(place) = &place {
            let shown = shown_path(&place.to_string_lossy(), account);
            let projects = kuvo_services::git::read_projects(&self.home).unwrap_or_default();
            let listed = projects.iter().find(|each| {
                each.get("directory").and_then(Value::as_str) == Some(&*place.to_string_lossy())
                    && each.get("removed") != Some(&Value::Bool(true))
            });
            if let Some(listed) = listed {
                let name = listed.get("name").and_then(Value::as_str);
                let place = place.to_string_lossy();
                let called = kuvo_store::projects::project_name(name, &place).unwrap_or_default();
                return refused(format!(
                    "There's a project at {shown} already: {called}. Start sessions in it with start_session."
                ));
            }
            if let Some(why) = taken(place, named.is_some(), clone.is_some(), &shown) {
                return refused(why);
            }
        }
        let bot = caller.bot.as_ref();
        let asker = bot
            .and_then(|bot| bot.described.get("name").and_then(Value::as_str))
            .unwrap_or(&caller.name);
        let mut given = json!({ "name": name });
        if args.get("git") == Some(&Value::Bool(false)) {
            given["git"] = json!(false);
        }
        if let Some(clone) = clone {
            given["clone"] = json!(clone);
        }
        if let Some(named) = &named {
            given["folder"] = json!(named);
        }
        let mut ask = json!({ "action": action, "session": caller.session, "name": asker, "project": name, "given": given });
        if let Some(child) = &caller.child { ask["child"] = json!(child); }
        if let Some(bot) = bot {
            ask["bot"] = json!(bot.id);
            if automatic {
                let super::super::answers::Came { text, failed, .. } = self.do_work(&ask).await;
                return Said {
                    text,
                    refused: failed,
                    delivery: None,
                    started_session: None,
                    answered_session: None,
                    wake: Default::default(),
                    send_result: None,
                };
            }
        }
        if self.ask_work(ask, args, clone, named.as_deref(), root.as_deref()).await.is_err() {
            return refused("Couldn't ask the user: this computer couldn't keep the ask.");
        }
        said(format!(
            "Asked the user, on a card in this conversation. {name} isn't made yet: you'll get their answer here as a message. Carry on with what you can meanwhile, or end your turn; don't ask again."
        ))
    }

    pub(super) async fn use_reset(
        &self,
        caller: Option<&Caller>,
        args: &Map<String, Value>,
    ) -> Said {
        let Some(caller) = caller else {
            return refused("Only a conversation on this computer can use a reset from here.");
        };
        let Some(wanted) = args
            .get("account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return refused("Say which account (account), as plan_limits lists it.");
        };
        if args.get("withdraw") == Some(&Value::Bool(true)) {
            // A saved row ID still works after an account disappears. If given a short
            // account name instead, resolve it exactly as the original reset request does.
            let mut withdrawn = self.withdraw_reset(caller.child.as_deref().unwrap_or(&caller.session), wanted);
            if !withdrawn
                && let Some(resets) = &self.resets
                && let Ok(row) = resets.find(wanted).await
                && let Some(id) = row["id"].as_str()
            {
                withdrawn = self.withdraw_reset(caller.child.as_deref().unwrap_or(&caller.session), id);
            }
            return if withdrawn {
                said("The pending reset ask was withdrawn.")
            } else {
                refused("No pending reset ask for that account in this conversation.")
            };
        }
        let Some(resets) = self.resets.as_ref() else {
            return refused("The coding agents aren't running here now, so no reset can be used.");
        };
        let row = match resets.find(wanted).await {
            Ok(row) => row,
            Err(why) => return refused(why),
        };
        let id = row["id"].as_str().unwrap_or_default();
        let name = row["title"].as_str().unwrap_or_default();
        let offer = match resets.offer(id).await {
            Ok(offer) => offer,
            Err(error) => {
                return refused(format!(
                    "{name}'s resets can't be used now: {}",
                    kuvo_services::usage::resets::refusal_words(error).await
                ));
            }
        };
        if offer["always"] == true {
            let (text, error) = resets.spend_for(id, &caller.name, false, true).await;
            return Said {
                text,
                refused: error,
                delivery: None,
                started_session: None,
                answered_session: None,
                wake: Default::default(),
                send_result: None,
            };
        }
        let mut reset =
            json!({"row":id,"account":name,"service":row["service"],"count":offer["count"]});
        if let Some(refills) = offer.get("refills") {
            reset["refills"] = refills.clone();
        }
        let (asker, count) = (&caller.name, &offer["count"]);
        let mut ask = json!({
            "action": "resetLimits", "session": caller.session, "name": asker, "project": name,
            "folderName": "", "reset": reset,
            "words": {
                "title": format!("{asker} asks to use a reset"),
                "body": format!("Use 1 of {name}'s {count} available rate-limit resets."),
            },
        });
        if let Some(child) = &caller.child { ask["child"] = json!(child); }
        if let Some(bot) = caller.works_for() {
            ask["bot"] = json!(bot.bot);
        }
        if self.ask_work(ask, args, None, None, None).await.is_err() {
            return refused("Couldn't ask the user for a reset: this computer couldn't keep the ask.");
        }
        said(format!(
            "Asked the user to use one of {name}'s resets, on a card in this conversation. None is used yet: you'll get their answer here as a message. Carry on with what you can meanwhile, or end your turn; withdraw takes the ask back."
        ))
    }

    /// This conversation's open ask for `account`'s reset (its id or name), taken back; whether
    /// there was one.
    fn withdraw_reset(&self, session: &str, account: &str) -> bool {
        let named = |ask: &Value| {
            ask["reset"]["row"] == account
                || ask["reset"]["account"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(account))
        };
        self.change_asks(|asks| {
            let before = asks.len();
            asks.retain(|ask| {
                !(is_reset(ask)
                    && (ask["session"] == session || ask["child"] == session)
                    && !ask["answered"].is_object()
                    && !ask["answering"].is_number()
                    && named(ask))
            });
            before != asks.len()
        })
        .unwrap_or(false)
    }

    /// What's asked, kept for the user to answer (one open card a conversation for each
    /// project or account), its answer to be told as a message.
    async fn ask_work(
        &self,
        mut ask: Value,
        args: &Map<String, Value>,
        clone: Option<&str>,
        named: Option<&Path>,
        root: Option<&Path>,
    ) -> Result<(), (u16, String)> {
        let why = args.get("why").and_then(Value::as_str).and_then(kuvo_engine::ask_reason);
        let project = ask["project"].as_str().unwrap_or_default().to_owned();
        let folder = named
            .map(Path::to_path_buf)
            .or_else(|| project_place(&project, root));
        self.change_asks(|asks| {
            let same = asks.iter_mut().find(|each| {
                !each["answered"].is_object()
                    && !each["answering"].is_number()
                    && each["reset"]["row"] == ask["reset"]["row"]
                    && each["session"] == ask["session"]
                    && each["action"] == ask["action"]
                    && each["project"].as_str().unwrap_or_default().to_lowercase()
                        == project.to_lowercase()
            });
            if let Some(same) = same {
                same["late"] = json!(true);
                // (Asked again now: what its late answer answers was asked now, too.)
                same["lastAsked"] = json!(kuvo_store::now_ms());
                return;
            }
            let mut bytes = [0u8; 12];
            let _ = getrandom::fill(&mut bytes);
            let letters = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
            let id: String = bytes
                .iter()
                .map(|byte| letters[usize::from(*byte) % 62] as char)
                .collect();
            let prefix = if is_reset(&ask) { reset_prefix() } else { "wak_" };
            ask["id"] = json!(format!("{prefix}{id}"));
            ask["late"] = json!(true);
            if let Some(why) = why { ask["why"] = json!(why); }
            let base = named
                .and_then(Path::file_name)
                .map(|base| base.to_string_lossy().into_owned());
            if let Some(clone) = clone {
                ask["clone"] = json!(clone);
            }
            if !is_reset(&ask) {
                ask["folderName"] = json!(
                    base.or_else(|| folder_name(&project))
                        .unwrap_or(project.clone())
                );
                ask["folder"] = json!(folder);
            }
            ask["at"] = json!(kuvo_store::now_ms());
            asks.push(ask.clone());
        })?;
        if let Some(bot) = ask["bot"].as_str() {
            self.records.note_changed(bot);
        }
        Ok(())
    }
}

#[cfg(test)]
mod weigh_tests {
    use serde_json::json;

    use super::{DAY_MS, weigh};

    /// What list_sessions lists by default, and says whole: what needs its lead now, at any age,
    /// and what was active in the last day; an old error in a short line; the rest left to all.
    #[test]
    fn what_matters_now() {
        let now = 100 * DAY_MS;
        let old = json!(now - 3 * DAY_MS);
        let row = |state: &str| json!({"state": state, "active": old, "started": old});
        assert_eq!(weigh(&row("asking"), now), (true, true));
        assert_eq!(weigh(&row("working"), now), (true, true));
        assert_eq!(weigh(&row("limit"), now), (true, true));
        assert_eq!(weigh(&row("failed"), now), (true, false));
        assert_eq!(weigh(&row("finished"), now), (false, false));
        let mut left = row("finished");
        left["leftRunning"] = json!(["npm run dev"]);
        assert_eq!(weigh(&left, now), (true, true));
        let recent = json!({"state": "finished", "active": now - DAY_MS + 60_000, "started": old});
        assert_eq!(weigh(&recent, now), (true, true));
        // (Another computer's row kept from before tells when it began, not when it was active.)
        let kept = json!({"state": "idle", "started": now - 60_000});
        assert_eq!(weigh(&kept, now), (true, true));
    }
}
