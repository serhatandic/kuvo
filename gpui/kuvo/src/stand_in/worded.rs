//! The words a box puts beside a known size, time or count on what it answers (`sizeWords`,
//! `atWords`, `atShort`, Activity's `words`…), put on the stand-in's answers by the box's own rule
//! (`kuvo_protocol::display_words`), at the stand-in's clock.

use std::io::{BufRead, Read};

use kuvo_protocol::bot_words;
use kuvo_protocol::section_lines::command_title;
use kuvo_protocol::display_words::{Direction, TimestampUnit, at_work, size_fields, subagents_row, time_fields};
use serde_json::{Value, json};

use Direction::{Future, Past};
use TimestampUnit::{Milliseconds as Ms, Seconds};

/// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
/// Takes off a bot list what a box from before it worded its rows leaves out.
pub(super) fn unword_bots(route: &str, value: &mut Value) {
    if matches!(route, "kuvo/bots" | "kuvo/bots/events") {
        for list in ["bots", "elsewhere"] {
            each(value, list, |bot| {
                for field in ["line", "mark", "modelWords"] {
                    bot.as_object_mut().map(|bot| bot.remove(field));
                }
            });
        }
    }
}

/// Words `value`, an answer to `route` (or a line of following it), as its box words it.
pub(super) fn word(route: &str, value: &mut Value, now: f64) {
    let route = route.strip_suffix("/events").unwrap_or(route);
    let parts: Vec<&str> = route.split('/').collect();
    match parts.as_slice() {
        ["kuvo", "file", "info"] if value["exists"] == true => size_fields(value),
        ["kuvo", "library"] | ["kuvo", "setup", "library"] => each(value, "items", |item| library_item(item, now)),
        ["kuvo", "library", _] => library_item(value, now),
        ["kuvo", "computers"] => each(value, "computers", |computer| {
            time_fields(computer, "lastSeen", Ms, now, Past);
            each(computer, "atWork", |work| {
                time_fields(work, "since", Ms, now, Past);
            });
        }),
        ["kuvo", "bots"] => {
            each(value, "bots", |bot| {
                time_fields(bot, "wakes", Seconds, now, Future);
                wake_chip(bot);
                bot_words::word(bot, false, now);
            });
            each(value, "elsewhere", |bot| {
                time_fields(bot, "wakes", Seconds, now, Future);
                wake_chip(bot);
                time_fields(bot, "lastSeen", Ms, now, Past);
                bot_words::word(bot, true, now);
            });
        }
        ["kuvo", "groups"] => each(value, "groups", |group| {
            if let Some(last) = group.get_mut("last") {
                time_fields(last, "time", Seconds, now, Past);
            }
            if let Some(meeting) = group.get_mut("meeting") {
                time_fields(meeting, "next", Seconds, now, Future);
            }
        }),
        ["kuvo", "groups", _] => each(value, "messages", |message| {
            time_fields(message, "time", Seconds, now, Past);
        }),
        ["kuvo", "wakes"] => each(value, "sessions", |schedule| self::schedule(schedule, now)),
        ["kuvo", "wakes", _] => schedule(value, now),
        ["kuvo", "work-queue"] => {
            for key in ["items", "removed"] {
                each(value, key, |item| queue_item(item, now));
            }
        }
        ["kuvo", "work-queue", "items", _] => {
            if let Some(item) = value.get_mut("item") {
                queue_item(item, now);
            }
        }
        ["kuvo", "work", "subagents", _] => {
            each(value, "active", |active| {
                time_fields(active, "since", Ms, now, Past);
            });
            each(value, "done", |done| {
                time_fields(done, "started", Ms, now, Past);
                time_fields(done, "ended", Ms, now, Past);
            });
            let (working, asking) = count(&value["active"], |row| row["asking"] == true);
            let done = value["done"].as_array().map_or(0, Vec::len);
            value["words"] = json!(at_work(working, asking));
            value["rowWords"] = json!(subagents_row(working, asking, done));
        }
        ["kuvo", "work", "subagents", _, "done"] => each(value, "done", |done| {
            time_fields(done, "started", Ms, now, Past);
            time_fields(done, "ended", Ms, now, Past);
        }),
        ["kuvo", "work", "background", _, "finished"] => each(value, "finished", |ended| {
            time_fields(ended, "ended", Ms, now, Past);
        }),
        ["kuvo", "work", "background", _] => {
            each(value, "commands", |command| {
                time_fields(command, "started", Ms, now, Past);
                command["title"] = json!(command_title(command["title"].as_str(), command["command"].as_str().unwrap_or_default()));
            });
            each(value, "finished", |ended| {
                time_fields(ended, "ended", Ms, now, Past);
            });
            if let Some(activity) = value.get_mut("activity").filter(|activity| activity.is_object()) {
                each(activity, "sessions", |row| {
                    time_fields(row, "since", Ms, now, Past);
                });
                // (Words a test gave are said as it gave them.)
                if activity["words"].is_null() {
                    let sessions: Value = activity["sessions"].as_array().into_iter().flatten().filter(|row| row["subagent"] != true).cloned().collect();
                    let (working, asking) = count(&sessions, |row| row["state"] == "asking");
                    activity["words"] = json!(at_work(working, asking));
                }
            }
        }
        _ => {}
    }
}

/// How many of `rows` work, and how many wait on you.
fn count(rows: &Value, asking: impl Fn(&Value) -> bool) -> (usize, usize) {
    let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
    let waiting = rows.iter().filter(|row| asking(row)).count();
    (rows.len() - waiting, waiting)
}

fn each(value: &mut Value, key: &str, mut word: impl FnMut(&mut Value)) {
    value.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten().for_each(|row| word(row));
}

fn library_item(item: &mut Value, now: f64) {
    size_fields(item);
    time_fields(item, "at", Seconds, now, Past);
}

fn schedule(schedule: &mut Value, now: f64) {
    time_fields(schedule, "next", Seconds, now, Future);
    each(schedule, "wakes", |wake| {
        time_fields(wake, "due", Seconds, now, Future);
    });
    each(schedule, "watches", |watch| {
        time_fields(watch, "next", Seconds, now, Future);
    });
}

fn queue_item(item: &mut Value, now: f64) {
    for key in ["created", "updated", "removed", "lastNote"] {
        if let Some(stamp) = item.get_mut(key).filter(|stamp| stamp.is_object()) {
            time_fields(stamp, "at", Ms, now, Past);
        }
    }
    for key in ["activity", "notes", "events", "files", "handed"] {
        each(item, key, |entry| {
            time_fields(entry, "at", Ms, now, Past);
            if key == "files" {
                size_fields(entry);
            }
        });
    }
}

/// A bot's conversation chip, as its box says it (`wakeChip`, and `wakeScheduled` without its
/// waking).
fn wake_chip(bot: &mut Value) {
    let due = bot["wakesWords"].as_str();
    let watching = bot["watching"].as_u64().is_some_and(|count| count > 0);
    let scheduled = match due {
        None if !watching => None,
        _ if bot["paused"] == true => Some("Wake-ups paused".to_owned()),
        Some("due now") => Some("Wake-up due".into()),
        Some(words) => Some(format!("Wakes {words}")),
        None => Some("Watches".into()),
    };
    let chip = if bot["now"]["waking"] == true { Some("Waking up…".to_owned()) } else { scheduled.clone() };
    if let Some(scheduled) = scheduled {
        bot["wakeScheduled"] = scheduled.into();
    }
    if let Some(chip) = chip {
        bot["wakeChip"] = chip.into();
    }
}

/// A followed route's reader, each line (or event's `data:` line) that's JSON worded as it's read.
pub(super) struct Lines<F> {
    reader: Box<dyn BufRead + Send>,
    line: Vec<u8>,
    at: usize,
    word: F,
}

impl<F: FnMut(&mut Value)> Lines<F> {
    pub(super) fn new(reader: Box<dyn BufRead + Send>, word: F) -> Lines<F> {
        Lines { reader, line: Vec::new(), at: 0, word }
    }
}

impl<F: FnMut(&mut Value)> Read for Lines<F> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl<F: FnMut(&mut Value)> BufRead for Lines<F> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.at >= self.line.len() {
            let mut line = Vec::new();
            self.reader.read_until(b'\n', &mut line)?;
            let (prefix, rest) = line.strip_prefix(b"data: ").map_or((&b""[..], &line[..]), |rest| (&b"data: "[..], rest));
            let end = rest.iter().rposition(|byte| !byte.is_ascii_whitespace()).map_or(0, |at| at + 1);
            if let Ok(mut value) = serde_json::from_slice::<Value>(&rest[..end]) {
                (self.word)(&mut value);
                line = [prefix, value.to_string().as_bytes(), &rest[end..]].concat();
            }
            (self.line, self.at) = (line, 0);
        }
        Ok(&self.line[self.at..])
    }

    fn consume(&mut self, amount: usize) {
        self.at += amount;
    }
}
