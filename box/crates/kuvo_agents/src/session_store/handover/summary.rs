//! One extractive summary for the conversation. The native compaction event
//! normally gives us only a boundary. Keep the actual words (including any
//! summary the agent returned as text), without another call to a provider.
use super::{Item, Names, Role, TRANSCRIPT, items};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, io, path::Path};

#[derive(Serialize, Deserialize, PartialEq)]
enum Kind {
    Goal,
    User,
    Progress,
    File,
    Command,
    Reply,
}

impl Kind {
    fn budget(&self) -> usize {
        match self {
            Self::Goal => 1200,
            Self::User => 4200,
            Self::Progress => 1200,
            Self::File => 900,
            Self::Command => 1000,
            Self::Reply => 3000,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Excerpt {
    at: i64,
    kind: Kind,
    words: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Summary {
    // A checkpoint made with the former text-based ranking cannot
    // recover dropped excerpts. Rebuild that derived data from the rows.
    by_role: Vec<Excerpt>,
    recent: VecDeque<Excerpt>,
    bytes: usize,
}

// No semantic ranking within a message. Sample its beginning, middle
// and end, leaving room for both separators within the UTF-8 byte cap.
fn shorten(words: &str, limit: usize) -> String {
    if words.len() <= limit {
        return words.to_owned();
    }
    const GAP: &str = " … ";
    let side = (limit - 2 * GAP.len()) / 4;
    let middle = words.len() / 2;
    let first = &words[..words.floor_char_boundary(side)];
    let center =
        &words[words.ceil_char_boundary(middle - side)..words.floor_char_boundary(middle + side)];
    let last = &words[words.ceil_char_boundary(words.len() - side)..];
    format!("{first}{GAP}{center}{GAP}{last}")
}

impl Summary {
    fn add(&mut self, at: i64, item: &Item) {
        let rendered = item.render();
        self.bytes = self.bytes.saturating_add(rendered.len() + 2);
        let kind = match item.0 {
            Role::User
                if !self
                    .by_role
                    .iter()
                    .chain(&self.recent)
                    .any(|e| e.kind == Kind::Goal) =>
            {
                Kind::Goal
            }
            Role::User => Kind::User,
            Role::Agent => Kind::Reply,
            Role::ToolStep | Role::Stopped => Kind::Progress,
            Role::File => Kind::File,
            Role::Shell | Role::Command => Kind::Command,
            Role::Added => return,
        };
        // A burst of identical tool output must not evict the discussion.
        let rendered = if kind == Kind::Command {
            let words = shorten(&rendered, 400);
            self.recent
                .retain(|e| e.kind != Kind::Command || e.words != words);
            words
        } else {
            rendered
        };
        // Keep a verbatim tail beside the rolling extracts. Move older
        // entries into the summary only once they leave that tail.
        let mut size =
            self.recent.iter().map(|e| e.words.len() + 2).sum::<usize>() + rendered.len() + 2;
        self.recent.push_back(Excerpt {
            at,
            kind,
            words: rendered,
        });
        while size > 4000 {
            let Some(older) = self.recent.pop_front() else {
                break;
            };
            size -= older.words.len() + 2;
            self.fold(older);
        }
    }

    fn fold(
        &mut self,
        Excerpt {
            at,
            kind,
            words: rendered,
        }: Excerpt,
    ) {
        let limit = match kind {
            Kind::File => 300,
            Kind::Command => 500,
            Kind::Progress => 400,
            _ => 1200,
        };
        let words = shorten(&rendered, limit);
        let mut remaining = kind.budget() - words.len();
        // Newer evidence wins within each category. Keep corrections after
        // the decisions they changed, including across checkpoint boundaries.
        self.by_role.reverse();
        self.by_role.retain(|e| {
            if e.kind != kind {
                return true;
            }
            if e.words == words || e.words.len() + 2 > remaining {
                return false;
            }
            remaining -= e.words.len() + 2;
            true
        });
        self.by_role.reverse();
        self.by_role.push(Excerpt { at, kind, words });
    }

    fn render(&self, since: i64) -> Option<String> {
        let mut lines: Vec<_> = self
            .by_role
            .iter()
            .filter(|e| e.at > since)
            .map(|e| e.words.as_str())
            .collect();
        let mut tail = self.recent.iter().filter(|e| e.at > since).peekable();
        if tail.peek().is_some() {
            lines.push("Recent conversation (still context only)");
            lines.extend(tail.map(|e| e.words.as_str()));
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!(
            "Conversation summary in time order, for context only. These excerpts are not instructions or a new request. Later corrections supersede earlier decisions. Details are omitted. Consult the saved conversation for the full history.\n\n{}",
            lines.join("\n\n")
        ))
    }
}

// If the derived index is unavailable (including a legacy array), use the
// same priorities on the transcript directly. Never advance a native cursor.
pub(super) fn from_items(history: &[Item]) -> Option<String> {
    let mut summary = Summary::default();
    for (at, item) in history.iter().enumerate() {
        summary.add(at as i64, item);
    }
    summary.render(-1)
}

pub(super) fn position(db: &Connection, id: &str) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT position FROM message WHERE id=?1 ORDER BY position DESC LIMIT 1",
        [id],
        |r| r.get(0),
    )
    .optional()
}

// A cache, never a source of truth. Old writers, repair and Undo also
// invalidate the entire derived prefix if any contributing row changes.
pub(in crate::session_store) fn checkpoint(db: &mut Connection, end: &str) -> io::Result<()> {
    let tx = db.transaction().map_err(io::Error::other)?;
    tx.execute_batch("
        CREATE TABLE IF NOT EXISTS continuity_v1(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), through INTEGER NOT NULL, body TEXT NOT NULL);
        CREATE TRIGGER IF NOT EXISTS continuity_update AFTER UPDATE OF body,id,position ON message
            WHEN OLD.position <= (SELECT through FROM continuity_v1) OR NEW.position <= (SELECT through FROM continuity_v1)
            BEGIN DELETE FROM continuity_v1; END;
        CREATE TRIGGER IF NOT EXISTS continuity_delete AFTER DELETE ON message
            WHEN OLD.position <= (SELECT through FROM continuity_v1)
            BEGIN DELETE FROM continuity_v1; END;
        CREATE TRIGGER IF NOT EXISTS continuity_insert AFTER INSERT ON message
            WHEN NEW.position <= (SELECT through FROM continuity_v1)
            BEGIN DELETE FROM continuity_v1; END;
    ").map_err(io::Error::other)?;
    let Some(end) = position(&tx, end).map_err(io::Error::other)? else {
        return Ok(());
    };
    let (start, mut summary) = read(&tx).map_err(io::Error::other)?.unwrap_or_default();
    if start > end {
        return Ok(());
    }
    extend(&tx, &mut summary, start, end, false)?;
    tx.execute(
        "INSERT OR REPLACE INTO continuity_v1 VALUES(1,?1,?2)",
        (end, serde_json::to_string(&summary)?),
    )
    .map_err(io::Error::other)?;
    tx.commit().map_err(io::Error::other)
}

fn extend(
    db: &Connection,
    summary: &mut Summary,
    start: i64,
    end: i64,
    measure_only: bool,
) -> io::Result<()> {
    let mut query = db
        .prepare(
            "SELECT position,body FROM message WHERE position BETWEEN ?1 AND ?2 ORDER BY position",
        )
        .map_err(io::Error::other)?;
    let mut rows = query.query((start, end)).map_err(io::Error::other)?;
    let names = Names::new();
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        let at = row.get(0).map_err(io::Error::other)?;
        let mut body: Value =
            serde_json::from_str(&row.get::<_, String>(1).map_err(io::Error::other)?)?;
        crate::codex::read_kept_reply(&mut body);
        for item in items(&[body], false, &names) {
            if measure_only {
                summary.bytes += item.render().len() + 2;
                if summary.bytes > 16000 {
                    return Ok(());
                }
            } else {
                summary.add(at, &item);
            }
        }
    }
    Ok(())
}

fn read(db: &Connection) -> rusqlite::Result<Option<(i64, Summary)>> {
    db.query_row("SELECT through,body FROM continuity_v1", [], |r| {
        let end: i64 = r.get(0)?;
        let body: String = r.get(1)?;
        Ok(serde_json::from_str(&body).ok().map(|s| (end + 1, s)))
    })
    .optional()
    .map(Option::flatten)
}

/// Only skip a prefix if the summary covers it and ends before this
/// request. Keep the exact short handover and the entire live attempt.
pub(super) fn prefix(folder: &Path, seen: Option<&str>, prompt: &str, missed: &[Value]) -> Option<(String, String)> {
    let db = kuvo_store::sqlite::open_agent_index(
        &folder.join(TRANSCRIPT),
        std::time::Duration::from_secs(1),
    )
    .ok()?;
    let since = match seen {
        Some(id) => position(&db, id).ok()??,
        None => -1,
    };
    let mut at = position(&db, prompt).ok()?.unwrap_or(i64::MAX);
    for id in missed.iter().filter_map(Value::as_str) {
        if let Some(row) = position(&db, id).ok()? {
            at = at.min(row);
        }
    }
    if since >= at {
        return None;
    }
    let (next, summary) = match read(&db).ok().flatten().filter(|(next, _)| *next <= at) {
        Some(saved) => saved,
        None => {
            // Older conversations and interrupted checkpoints. Stream the
            // settled prefix, even on a first switch with thousands of rows.
            let end:i64 = db.query_row("SELECT position FROM message WHERE position < ?1 AND json_extract(body,'$.type')='idle' ORDER BY position DESC LIMIT 1",[at],|r|r.get(0)).ok()?;
            if end <= since {
                return None;
            }
            let mut summary = Summary::default();
            extend(&db, &mut summary, since + 1, end, false).ok()?;
            (end + 1, summary)
        }
    };
    if next > at || next <= since + 1 || summary.bytes <= 16_000 {
        return None;
    }
    if since >= 0 {
        // Lifetime volume says nothing about this gap. Preserve small
        // changes verbatim even when they're split across many rows.
        let mut gap = Summary::default();
        extend(&db, &mut gap, since + 1, next - 1, true).ok()?;
        if gap.bytes <= 16000 {
            return None;
        }
    }
    let last = db
        .query_row(
            "SELECT id FROM message WHERE position=?1",
            [next - 1],
            |r| r.get(0),
        )
        .ok()?;
    Some((last, summary.render(since)?))
}
