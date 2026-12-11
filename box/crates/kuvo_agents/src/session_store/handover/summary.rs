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
    Decision,
    User,
    Progress,
    File,
    Command,
    Work,
}

impl Kind {
    fn budget(&self) -> usize {
        match self {
            Self::Goal => 1200,
            Self::Decision => 3600,
            Self::User => 1800,
            Self::Progress => 1800,
            Self::File => 900,
            Self::Command => 1000,
            Self::Work => 1800,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Excerpt {
    at: i64,
    kind: Kind,
    words: String,
    focus: Option<usize>,
}

#[derive(Default, Serialize, Deserialize)]
struct Summary {
    excerpts: Vec<Excerpt>,
    recent: VecDeque<Excerpt>,
    bytes: usize,
}

// Leave room for the middle of long reports. A changed decision or open
// task often occurs between a preamble and a long appendix of test output.
const DECISIONS: &[&str] = &[
    "decision",
    "decided",
    "instead",
    "supersed",
    "agreed",
    "correction",
    "approved",
    "no longer",
    "must ",
    "do not ",
    "never ",
    "replaced",
];
const WORK: &[&str] = &[
    "pending",
    "todo",
    "remaining",
    "completed",
    "blocked",
    "next step",
    "outstanding",
];

fn cue(words: &str, cues: &[&str]) -> Option<usize> {
    cues.iter().filter_map(|cue| words.rfind(cue)).max()
}

fn shorten(words: &str, limit: usize, focus: Option<usize>) -> String {
    if words.len() <= limit {
        return words.to_owned();
    }
    if let Some(at) = focus.filter(|at| *at > limit / 3 && *at < words.len() - limit / 3) {
        let first = words.floor_char_boundary(limit / 6);
        let start = words.ceil_char_boundary(at - limit / 6);
        let end = words.floor_char_boundary((at + limit / 2 - 12).min(words.len() - first));
        let last = words.ceil_char_boundary(words.len() - first);
        return format!(
            "{} … {} … {}",
            &words[..first],
            &words[start..end],
            &words[last..]
        );
    }
    let first = words.floor_char_boundary(limit / 2);
    let last = words.ceil_char_boundary(words.len() - limit / 2 + 6);
    format!("{} … {}", &words[..first], &words[last..])
}

impl Summary {
    fn add(&mut self, at: i64, item: &Item) {
        let rendered = item.render();
        self.bytes = self.bytes.saturating_add(rendered.len() + 2);
        let mut focus = None;
        let kind = match item.0 {
            Role::User | Role::Agent => {
                // ASCII folding preserves byte offsets for multilingual messages.
                let lower = rendered.to_ascii_lowercase();
                let decision = cue(&lower, DECISIONS);
                focus = decision.or_else(|| cue(&lower, WORK));
                if item.0 == Role::User
                    && !self
                        .excerpts
                        .iter()
                        .chain(&self.recent)
                        .any(|e| e.kind == Kind::Goal)
                {
                    Kind::Goal
                } else if decision.is_some() {
                    Kind::Decision
                } else if item.0 == Role::User {
                    Kind::User
                } else if focus.is_some() {
                    Kind::Work
                } else {
                    Kind::Progress
                }
            }
            Role::File => Kind::File,
            Role::Stopped => Kind::Progress,
            Role::Shell | Role::Command => Kind::Command,
            Role::Added => return,
        };
        // A burst of identical tool output must not evict the discussion.
        let rendered = if kind == Kind::Command {
            let words = shorten(&rendered, 400, None);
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
            focus,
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
            focus,
        }: Excerpt,
    ) {
        let limit = match kind {
            Kind::File => 300,
            Kind::Command => 500,
            _ => 1200,
        };
        let words = shorten(&rendered, limit, focus);
        let mut remaining = kind.budget() - words.len();
        // Newer evidence wins within each category. Keep corrections after
        // the decisions they changed, including across checkpoint boundaries.
        self.excerpts.reverse();
        self.excerpts.retain(|e| {
            if e.kind != kind {
                return true;
            }
            if e.words == words || e.words.len() + 2 > remaining {
                return false;
            }
            remaining -= e.words.len() + 2;
            true
        });
        self.excerpts.reverse();
        self.excerpts.push(Excerpt {
            at,
            kind,
            words,
            focus: None,
        });
    }

    fn render(&self, since: i64) -> Option<String> {
        let mut lines: Vec<_> = self
            .excerpts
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
pub(super) fn prefix(folder: &Path, seen: Option<&str>, prompt: &str) -> Option<(String, String)> {
    let db = kuvo_store::sqlite::open_agent_index(
        &folder.join(TRANSCRIPT),
        std::time::Duration::from_secs(1),
    )
    .ok()?;
    let since = match seen {
        Some(id) => position(&db, id).ok()??,
        None => -1,
    };
    let at = position(&db, prompt).ok()?.unwrap_or(i64::MAX);
    if since >= at {
        return None;
    }
    let (next, summary) = match read(&db).ok().flatten() {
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
