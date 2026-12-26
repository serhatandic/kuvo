use super::protocol::{HoldKind, Output};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

struct Entry {
    offset: u64,
    bytes: usize,
    live_only: bool,
}

struct Ask {
    id: Value,
    method: String,
    line: String,
    /// What an answer for this very request names (`line_digest`).
    digest: String,
}

/// What becomes of an answer the controller sends.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Answered {
    /// It goes to the agent.
    Deliver,
    /// It answers a request already settled: the agent has its answer.
    Duplicate,
    /// It names another request than the one open under its number now.
    OtherRequest,
}

pub(super) struct Journal {
    path: PathBuf,
    file: File,
    entries: VecDeque<Entry>,
    pending: BTreeMap<u64, Ask>,
    settled: BTreeSet<String>,
    pub seq: u64,
    bytes: u64,
    limit: u64,
    pub pinned: bool,
    kind: HoldKind,
}

impl Journal {
    pub fn open(path: PathBuf, kind: HoldKind, limit: u64) -> io::Result<Self> {
        // Only a live holder replays the journal. After a reboot it is diagnostic evidence.
        kuvo_store::files::create_empty_unflushed(&path)?;
        let file = File::options().read(true).write(true).open(&path)?;
        Ok(Self {
            path,
            file,
            entries: VecDeque::new(),
            pending: BTreeMap::new(),
            settled: BTreeSet::new(),
            seq: 0,
            bytes: 0,
            limit,
            pinned: false,
            kind,
        })
    }

    pub fn first(&self) -> u64 {
        self.seq + 1 - self.entries.len() as u64
    }

    pub(crate) fn range_available(&self, from: u64) -> bool {
        from.saturating_add(1) >= self.first()
    }

    /// Keep a small safety tail: a controller may have received lines before its
    /// adapter records the start of a child turn. Acknowledgement alone is not
    /// a durable checkpoint for reconstructing an already-running turn.
    pub fn trim_acknowledged(&mut self, through: u64, force: bool) -> io::Result<()> {
        let reserve = if force {
            0
        } else {
            (self.limit / 16).min(256_000)
        };
        let mut bytes = self.bytes;
        let mut count = 0;
        let first = self.first();
        for (index, entry) in self.entries.iter().enumerate() {
            if first + index as u64 > through || bytes <= reserve {
                break;
            }
            bytes -= entry.bytes as u64;
            count += 1;
        }
        // Batch partial rewrites; truncating the entire file is cheap.
        if force || bytes == 0 || self.bytes - bytes >= reserve.max(1) {
            self.discard(count)?;
        }
        Ok(())
    }

    /// Append without ever exceeding the byte budget. Return false for a line
    /// that cannot fit even on its own (the live controller can still receive it).
    pub fn append(&mut self, line: &str, acked: u64) -> io::Result<bool> {
        let bytes = line.len() + 1;
        if self.bytes.saturating_add(bytes as u64) > self.limit {
            let needed = self
                .bytes
                .saturating_add(bytes as u64)
                .saturating_sub(self.limit);
            let acked_bytes = self
                .entries
                .iter()
                .take(acked.saturating_add(1).saturating_sub(self.first()) as usize)
                .map(|entry| entry.bytes as u64)
                .sum::<u64>();
            // If acknowledged history can make room, don't evict unacknowledged
            // lines merely to reach the usual half-full compaction target.
            let target = (self.limit / 2).min(self.limit.saturating_sub(bytes as u64));
            let drop_bytes = if acked_bytes >= needed {
                acked_bytes.min(self.bytes - target)
            } else {
                self.bytes - target
            };
            let mut dropped = 0;
            let count = self
                .entries
                .iter()
                .take_while(|entry| {
                    if dropped >= drop_bytes {
                        return false;
                    }
                    dropped += entry.bytes as u64;
                    true
                })
                .count();
            self.discard(count)?;
        }
        self.seq += 1;
        let live_only = match self.kind {
            HoldKind::JsonRpc => false,
            HoldKind::ControlJson => {
                line.contains("\"control_request\"")
                    && serde_json::from_str::<Value>(line)
                        .is_ok_and(|message| message["type"] == "control_request")
            }
            HoldKind::Raw => false,
        };
        if bytes as u64 > self.limit {
            if self.kind == HoldKind::JsonRpc {
                self.note_ask(line);
            }
            return Ok(false);
        }
        self.file.seek(SeekFrom::Start(self.bytes))?;
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.entries.push_back(Entry {
            offset: self.bytes,
            bytes,
            live_only,
        });
        self.bytes += bytes as u64;
        if self.kind == HoldKind::JsonRpc {
            self.note_ask(line);
        }
        Ok(true)
    }

    fn discard(&mut self, count: usize) -> io::Result<()> {
        if count == 0 {
            return Ok(());
        }
        let start = self
            .entries
            .get(count)
            .map_or(self.bytes, |entry| entry.offset);
        let remaining = self.bytes - start;
        if remaining == 0 {
            self.file.set_len(0)?;
        } else {
            self.file.seek(SeekFrom::Start(start))?;
            replace_from(&self.path, (&mut self.file).take(remaining))?;
            self.file = File::options().read(true).write(true).open(&self.path)?;
        }
        self.entries.drain(..count);
        for entry in &mut self.entries {
            entry.offset -= start;
        }
        self.bytes = remaining;
        Ok(())
    }

    pub fn replay(&mut self, seq: u64, through: u64) -> io::Result<Option<Output>> {
        let Some(entry) = seq
            .checked_sub(self.first())
            .and_then(|index| self.entries.get(index as usize))
        else {
            return Err(super::invalid(
                "Holder journal no longer covers the replay cursor",
            ));
        };
        if entry.live_only && seq <= through {
            return Ok(None);
        }
        self.file.seek(SeekFrom::Start(entry.offset))?;
        let mut bytes = vec![0; entry.bytes - 1];
        self.file.read_exact(&mut bytes)?;
        let line = String::from_utf8(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Some(Output::Line {
            sequence: seq,
            line,
            again: false,
        }))
    }

    pub fn open_asks(&self, through: u64) -> impl Iterator<Item = u64> {
        self.pending.range(..=through).map(|(&seq, _)| seq)
    }

    pub fn ask(&self, sequence: u64) -> Option<Output> {
        let ask = self.pending.get(&sequence)?;
        Some(Output::Line {
            sequence,
            line: ask.line.clone(),
            again: true,
        })
    }

    pub(crate) fn asks_are_portable(&self, methods: &[String]) -> bool {
        self.pending
            .values()
            .all(|ask| methods.contains(&ask.method))
    }

    fn note_ask(&mut self, line: &str) {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let Some(method) = message["method"].as_str() else {
            return;
        };
        if !message["id"].is_null() {
            if let Some(previous) = self.find_id(&message["id"]) {
                self.settle(previous);
            }
            self.settled.remove(&message["id"].to_string());
            self.pending.insert(
                self.seq,
                Ask {
                    id: message["id"].clone(),
                    method: method.into(),
                    line: line.into(),
                    digest: super::protocol::line_digest(line),
                },
            );
            if self.pending.len() > 1000 {
                self.pending.pop_first();
            }
        } else if matches!(method, "serverRequest/resolved" | "$/cancelRequest") {
            let params = &message["params"];
            let id = params
                .get("requestId")
                .filter(|id| !id.is_null())
                .unwrap_or(&params["id"]);
            let matches = self
                .pending
                .iter()
                .filter_map(|(&seq, ask)| match_id(&ask.id, id).then_some(seq))
                .collect::<Vec<_>>();
            for seq in matches {
                self.settle(seq);
            }
        }
    }

    /// A response to a known, already-settled request is a duplicate. A
    /// request ID may be reused by the native process; note_ask reopens it.
    /// An answer naming its request (`answers`) reaches only that request: one
    /// sent for a withdrawn request never reaches another given its number.
    pub(crate) fn acknowledge_answer(&mut self, line: &str, answers: Option<&str>) -> Answered {
        if self.kind == HoldKind::JsonRpc
            && let Ok(message) = serde_json::from_str::<Value>(line)
            && message.get("method").is_none()
            && !message["id"].is_null()
        {
            if let Some(seq) = self.find_id(&message["id"]) {
                if answers.is_some_and(|answers| self.pending[&seq].digest != answers) {
                    return Answered::OtherRequest;
                }
                self.settle(seq);
            } else if self.settled.contains(&message["id"].to_string()) {
                return Answered::Duplicate;
            }
        }
        Answered::Deliver
    }

    fn find_id(&self, id: &Value) -> Option<u64> {
        self.pending
            .iter()
            .find_map(|(&seq, ask)| (&ask.id == id).then_some(seq))
    }

    fn settle(&mut self, seq: u64) {
        if let Some(ask) = self.pending.remove(&seq) {
            self.settled.insert(ask.id.to_string());
        }
        if let Some(entry) = seq
            .checked_sub(self.first())
            .and_then(|index| self.entries.get_mut(index as usize))
        {
            entry.live_only = true;
        }
    }
}

fn match_id(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Value::String(s), Value::Number(n)) | (Value::Number(n), Value::String(s)) => {
            n.to_string() == *s
        }
        _ => false,
    }
}

fn replace_from(path: &Path, mut from: impl Read) -> io::Result<()> {
    kuvo_store::files::write_generated(path, |file| {
        io::copy(&mut from, file)?;
        Ok(())
    })
}
