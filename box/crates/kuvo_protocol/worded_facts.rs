//! Optional, additive display fields: a box words the raw value at reply time.
//! Older clients ignore the words, and newer clients may encounter older peers.

use super::{Answers, Shape, reply_fields::add};
use std::error::Error;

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
const COUNTS: &str = r#"{"list":{"object":{"text":"string","short?":"string","attention?":"bool"}}}"#;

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
            "GET kuvo/groups" | "GET kuvo/groups/events" => {
                time(answer, &["groups", "*", "last"], "timeWords", "timeShort")?;
                time(
                    answer,
                    &["groups", "*", "meeting"],
                    "nextWords",
                    "nextShort",
                )?;
            }
            "POST kuvo/groups" | "PATCH kuvo/groups/:id" => {
                time(answer, &["group", "last"], "timeWords", "timeShort")?;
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
            }
            "GET kuvo/work/background/:session" | "GET kuvo/work/background/:session/events" => {
                // The heading over its sessions (its subagents are counted in their own).
                add(answer, &["activity"], "words", COUNTS)?;
            }
            "GET kuvo/bots" | "GET kuvo/bots/events" => {
                for rows in ["bots", "elsewhere"] {
                    time(answer, &[rows, "*"], "wakesWords", "wakesShort")?;
                    add(answer, &[rows, "*"], "wakeScheduled", r#""string""#)?;
                    add(answer, &[rows, "*"], "wakeChip", r#""string""#)?;
                }
                time(
                    answer,
                    &["elsewhere", "*"],
                    "lastSeenWords",
                    "lastSeenShort",
                )?;
            }
            "GET kuvo/wakes/:session"
            | "GET kuvo/wakes/:session/events"
            | "POST kuvo/wakes/:session"
            | "POST kuvo/wakes/:session/pause"
            | "POST kuvo/wakes/:session/watch" => {
                time(answer, &["wakes", "*"], "dueWords", "dueShort")?;
                time(answer, &["watches", "*"], "nextWords", "nextShort")?;
            }
            "GET kuvo/wakes" | "GET kuvo/wakes/events" => {
                time(answer, &["sessions", "*"], "nextWords", "nextShort")?;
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
    Ok(())
}
