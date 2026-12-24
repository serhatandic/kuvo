//! Optional, additive display fields: a box words the raw value at reply time.
//! Older clients ignore the words, and newer clients may encounter older peers.

use super::{Answers, Child, Compound, Shape, reply_fields::{add, at}};
use std::error::Error;

/// What a bot's row says and how it's marked (`src/bot_words.rs`). A mark's kind is open: a
/// client draws none for one it doesn't know.
const BOT_LINE: &str = r#"{"object":{"words":"string","waiting?":"string","waking?":{"literal":true},"kept?":"string"}}"#;
const BOT_MARK: &str = r#"{"object":{"kind":"string","words":"string","short?":"string"}}"#;

fn time(
    answer: &mut Shape,
    path: &[&str],
    words: &'static str,
    short: &'static str,
) -> Result<(), Box<dyn Error>> {
    add(answer, path, words, r#""string""#)?;
    add(answer, path, short, r#""string""#)
}

fn stamp(answer: &mut Shape, path: &[&str]) -> Result<(), Box<dyn Error>> {
    time(answer, path, "atWords", "atShort")
}

/// A line of counts in pieces, drawn one right after the other (`display_words::CountPiece`).
const COUNTS: &str = r#"{"list":{"object":{"text":"string","short?":"string","attention?":"bool","failed?":"bool"}}}"#;

/// A section of a conversation's Activity on one line (`section_lines::SectionLine`).
const LINE: &str = r#"{"object":{"words":{"list":{"object":{"text":"string","short?":"string","attention?":"bool","failed?":"bool"}}},"count":"number","mark?":"string"}}"#;

fn item(answer: &mut Shape, path: &[&str]) -> Result<(), Box<dyn Error>> {
    for field in ["created", "updated", "removed", "lastNote"] {
        stamp(answer, &[path, &[field]].concat())?;
    }
    Ok(())
}

fn library(answer: &mut Shape, path: &[&str]) -> Result<(), Box<dyn Error>> {
    stamp(answer, path)?;
    add(answer, path, "size", r#""number""#)?;
    add(answer, path, "sizeWords", r#""string""#)
}

/// A bot has one row, `GET kuvo/bots`': every other answer that carries a whole bot takes that
/// row's shape, so a field added to the row can't make a box refuse its own answer.
fn one_bot_row(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let row = answers
        .routes
        .iter_mut()
        .find(|route| route.route == "GET kuvo/bots")
        .and_then(|route| at(route.answers.get_mut(&200)?, &["bots", "*"]))
        .ok_or("The exported kuvo/bots shape has changed")?
        .clone();
    for answer in answers.routes.iter_mut().flat_map(|route| route.answers.values_mut()) {
        if at(answer, &["bot", "deletes"]).is_none() {
            continue;
        }
        match at(answer, &["bot"]) {
            Some(Shape::Compound(Compound::OneOf(kinds))) => {
                for kind in kinds.to_mut() {
                    if let Some(kind) = kind.owned_mut()
                        && at(kind, &["deletes"]).is_some()
                    {
                        *kind = row.clone();
                    }
                }
            }
            Some(bot) => *bot = row.clone(),
            None => {}
        }
    }
    Ok(())
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for route in &mut answers.routes {
        let status = if route.route == "POST kuvo/groups" {
            201
        } else {
            200
        };
        let Some(answer) = route.answers.get_mut(&status) else {
            continue;
        };
        match route.route.as_str() {
            "GET kuvo/setup/outputs" | "GET kuvo/setup/outputs/events" => {
                add(answer, &["artifacts", "*", "latest"], "size", r#""number""#)?;
                add(
                    answer,
                    &["artifacts", "*", "latest"],
                    "sizeWords",
                    r#""string""#,
                )?;
            }
            "GET kuvo/artifacts" => add(
                answer,
                &["artifacts", "*", "latest"],
                "sizeWords",
                r#""string""#,
            )?,
            "GET kuvo/artifacts/timeline" => add(
                answer,
                &["entries", "*", "version"],
                "sizeWords",
                r#""string""#,
            )?,
            "GET kuvo/artifacts/:id"
            | "POST kuvo/artifacts/:id/pin"
            | "POST kuvo/artifacts/:id/restore" => {
                add(answer, &["versions", "*"], "sizeWords", r#""string""#)?;
            }
            "GET kuvo/library" | "GET kuvo/setup/library/events" => {
                library(answer, &["items", "*"])?
            }
            "GET kuvo/library/:id" | "POST kuvo/library/:id/hide" => library(answer, &[])?,
            "GET kuvo/work-queue" | "GET kuvo/work-queue/events" => {
                for key in ["items", "removed"] {
                    item(answer, &[key, "*"])?;
                }
            }
            "GET kuvo/work-queue/items/:item" => {
                item(answer, &["item"])?;
                for key in ["notes", "events", "activity", "files", "handed"] {
                    stamp(answer, &["item", key, "*"])?;
                }
                add(answer, &["item", "files", "*"], "sizeWords", r#""string""#)?;
                // When the first of those words changes (ms): a client with the item open reads it again then.
                add(answer, &["item"], "wordsChangeAt", r#""number""#)?;
            }
            "GET kuvo/box/at-work" | "GET kuvo/box/at-work/events" => {
                // The same session row type is also used by the Helper.
                time(answer, &["sessions", "*"], "sinceWords", "sinceShort")?;
                time(
                    answer,
                    &["computers", "*", "sessions", "*"],
                    "sinceWords",
                    "sinceShort",
                )?;
            }
            "GET kuvo/computers" | "GET kuvo/computers/events" => {
                for key in ["computers", "joining"] {
                    time(answer, &[key, "*"], "lastSeenWords", "lastSeenShort")?;
                    time(
                        answer,
                        &[key, "*", "atWork", "*"],
                        "sinceWords",
                        "sinceShort",
                    )?;
                }
            }
            // (`created`, when a group was made, is what a client puts them in order by.)
            "GET kuvo/groups" | "GET kuvo/groups/events" => {
                add(answer, &["groups", "*"], "created", r#""number""#)?;
                time(answer, &["groups", "*", "last"], "timeWords", "timeShort")?;
                add(answer, &["groups", "*", "last"], "line", r#""string""#)?;
                time(
                    answer,
                    &["groups", "*", "meeting"],
                    "nextWords",
                    "nextShort",
                )?;
            }
            "POST kuvo/groups" | "PATCH kuvo/groups/:id" => {
                let Some(Shape::Compound(Compound::OneOf(kinds))) = at(answer, &["group"]) else {
                    return Err("The exported group shape has changed".into());
                };
                let group = kinds.to_mut().iter_mut().filter_map(Child::owned_mut).find_map(|kind| at(kind, &["id"]).is_some().then_some(kind));
                add(group.ok_or("The exported group shape has changed")?, &[], "created", r#""number""#)?;
                time(answer, &["group", "last"], "timeWords", "timeShort")?;
                add(answer, &["group", "last"], "line", r#""string""#)?;
                time(answer, &["group", "meeting"], "nextWords", "nextShort")?;
            }
            "GET kuvo/groups/:id" | "GET kuvo/groups/:id/events" => {
                time(answer, &["messages", "*"], "timeWords", "timeShort")?;
            }
            "GET kuvo/work/subagents/:session" | "GET kuvo/work/subagents/:session/events" => {
                time(answer, &["active", "*"], "sinceWords", "sinceShort")?;
                time(answer, &["done", "*"], "startedWords", "startedShort")?;
                time(answer, &["done", "*"], "endedWords", "endedShort")?;
                // The heading over them, and the one row that stands for them all.
                add(answer, &[], "words", COUNTS)?;
                add(answer, &[], "rowWords", COUNTS)?;
                add(answer, &[], "line", LINE)?;
            }
            "GET kuvo/work/subagents/:session/done" => {
                time(answer, &["done", "*"], "startedWords", "startedShort")?;
                time(answer, &["done", "*"], "endedWords", "endedShort")?;
            }
            "GET kuvo/work/background/:session/finished" => {
                add(answer, &["finished", "*"], "ended", r#""number""#)?;
                time(answer, &["finished", "*"], "endedWords", "endedShort")?;
            }
            "GET kuvo/work/background/:session" | "GET kuvo/work/background/:session/events" => {
                // The heading over its sessions (its subagents are counted in their own).
                add(answer, &["activity"], "words", COUNTS)?;
                // Since when each has been at work, in words, and which computers can't be reached.
                for rows in ["sessions", "lastSeenSessions"] {
                    time(answer, &["activity", rows, "*"], "sinceWords", "sinceShort")?;
                }
                add(answer, &["activity"], "awayWords", r#""string""#)?;
                // Its sessions and its commands, each section on one line.
                add(answer, &["activity"], "line", LINE)?;
                add(answer, &[], "commandsLine", LINE)?;
                add(answer, &["commands", "*"], "title", r#""string""#)?;
                time(answer, &["commands", "*"], "startedWords", "startedShort")?;
                add(answer, &["finished", "*"], "ended", r#""number""#)?;
                time(answer, &["finished", "*"], "endedWords", "endedShort")?;
            }
            "GET kuvo/bots" | "GET kuvo/bots/events" => {
                for rows in ["bots", "elsewhere"] {
                    time(answer, &[rows, "*"], "wakesWords", "wakesShort")?;
                    add(answer, &[rows, "*"], "wakeScheduled", r#""string""#)?;
                    add(answer, &[rows, "*"], "wakeChip", r#""string""#)?;
                    add(answer, &[rows, "*"], "lastReply", r#""string""#)?;
                    add(answer, &[rows, "*"], "first", r#"{"object":{"state":"string","words":"string","result?":"string"}}"#)?;
                    // Done, after work that took a while.
                    add(answer, &[rows, "*", "now"], "longWork", r#""bool""#)?;
                    add(answer, &[rows, "*"], "line", BOT_LINE)?;
                    add(answer, &[rows, "*"], "mark", BOT_MARK)?;
                }
                add(answer, &["bots", "*"], "modelWords", r#""string""#)?;
                time(
                    answer,
                    &["elsewhere", "*"],
                    "lastSeenWords",
                    "lastSeenShort",
                )?;
            }
            "GET kuvo/accounts/catalog" => {
                for rows in ["agents", "engine"] {
                    add(answer, &[rows, "*", "metadata"], "plan", r#""string""#)?;
                }
            }
            "GET kuvo/wakes/:session"
            | "GET kuvo/wakes/:session/events"
            | "POST kuvo/wakes/:session"
            | "POST kuvo/wakes/:session/pause"
            | "POST kuvo/wakes/:session/watch" => {
                time(answer, &["wakes", "*"], "dueWords", "dueShort")?;
                time(answer, &["watches", "*"], "nextWords", "nextShort")?;
                add(answer, &[], "line", LINE)?;
            }
            "GET kuvo/wakes" | "GET kuvo/wakes/events" => {
                time(answer, &["sessions", "*"], "nextWords", "nextShort")?;
                add(answer, &["sessions", "*"], "line", LINE)?;
                time(
                    answer,
                    &["sessions", "*", "wakes", "*"],
                    "dueWords",
                    "dueShort",
                )?;
                time(
                    answer,
                    &["sessions", "*", "watches", "*"],
                    "nextWords",
                    "nextShort",
                )?;
            }
            _ => {}
        }
    }
    one_bot_row(answers)?;
    // A Settings meter's window: when its `resetWords` next read otherwise (ms).
    let pages: [(&str, u16, &[&str]); 9] = [
        ("GET kuvo/settings/tabs/:tab", 200, &["sections", "*"]),
        ("GET kuvo/settings/tabs/:tab/events", 200, &["sections", "*"]),
        ("GET kuvo/settings/:section", 200, &[]),
        ("GET kuvo/settings/:section/events", 200, &[]),
        ("PATCH kuvo/settings/:section", 200, &[]),
        ("PATCH kuvo/settings/:section", 409, &["page"]),
        ("POST kuvo/settings/:section/:row/:action", 200, &[]),
        ("POST kuvo/settings/:section/:row/:action", 409, &["page"]),
        ("POST kuvo/settings/:section/:row/:action/check", 409, &["page"]),
    ];
    for (name, status, page) in pages {
        let answer = answers
            .routes
            .iter_mut()
            .find(|route| route.route == name)
            .and_then(|route| route.answers.get_mut(&status))
            .ok_or_else(|| format!("The exported {name} has no {status} answer"))?;
        let rows = [page, &["groups", "*", "rows", "*"]].concat();
        for row in [rows.clone(), [&rows[..], &["items", "*"]].concat()] {
            add(answer, &[&row[..], &["windows", "*"]].concat(), "wordsChangeAt", r#""number""#)?;
        }
    }
    Ok(())
}
