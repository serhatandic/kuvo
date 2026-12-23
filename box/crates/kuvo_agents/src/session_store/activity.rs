//! Most saved headers already have an activity stamp. For older ones, read only the
//! last real transcript row (preferences aren't conversation activity). Do not migrate on read
//! here (a page read takes an older array transcript into its database: `message_page`).
use super::{SessionHeader, TRANSCRIPT};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

/// Whether only its transcript can tell when the conversation was last active.
pub(super) fn lacks(header: &SessionHeader) -> bool {
    header
        .fields
        .get("time")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|time| !time.contains_key("activity"))
}

/// The header with when it was last active, and whether that's known (or known not to be): not
/// where its transcript couldn't be read.
pub(super) fn fill(folder: &Path, mut header: SessionHeader) -> (SessionHeader, bool) {
    let mut known = true;
    if lacks(&header)
        && let Some(time) = std::sync::Arc::make_mut(&mut header.fields)
            .get_mut("time")
            .and_then(serde_json::Value::as_object_mut)
    {
        let fallback = match saved(folder) {
            Ok(Some(at)) => Some(at),
            Ok(None) => time.get("created").and_then(serde_json::Value::as_u64),
            Err(_) => {
                known = false;
                time.get("idle").or_else(|| time.get("created")).and_then(serde_json::Value::as_u64)
            }
        };
        if let Some(at) = fallback {
            time.insert("activity".into(), at.into());
        }
    }
    (header, known)
}

fn saved(folder: &Path) -> io::Result<Option<u64>> {
    let database = folder.join(TRANSCRIPT);
    if database.try_exists()? {
        let db = kuvo_store::sqlite::open_agent_index(&database, std::time::Duration::from_secs(1))
            .map_err(io::Error::other)?;
        return db.query_row("SELECT coalesce(json_extract(body,'$.time.completed'),json_extract(body,'$.time.streamed'),json_extract(body,'$.time.created')) FROM message WHERE json_extract(body,'$.type') NOT IN ('model-switched','agent-switched') ORDER BY position DESC LIMIT 1", [], |row| row.get::<_,Option<u64>>(0)).optional().map(Option::flatten).map_err(io::Error::other);
    }
    let file = match File::open(folder.join("messages.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut tail = Tail::new(file)?;
    while let Some(row) = tail.row()? {
        if !matches!(row.kind, Kind::ModelSwitched | Kind::AgentSwitched)
            && let Some(at) = row
                .time
                .and_then(|time| time.completed.or(time.streamed).or(time.created))
        {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    ModelSwitched,
    AgentSwitched,
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct Row {
    #[serde(rename = "type")]
    kind: Kind,
    time: Option<Time>,
}
#[derive(Deserialize)]
struct Time {
    completed: Option<u64>,
    streamed: Option<u64>,
    created: Option<u64>,
}

/// Reverse block reader. Only a candidate row's small time projection is decoded, even if a
/// legacy tool output or picture makes that row large. Older rows aren't read at all.
struct Tail {
    file: File,
    at: u64,
    size: u64,
    block: Box<[u8; 32 * 1024]>,
    offset: Option<u64>,
    len: usize,
}
impl Tail {
    fn new(file: File) -> io::Result<Self> {
        let at = file.metadata()?.len();
        Ok(Self {
            file,
            at,
            size: at,
            block: Box::new([0; 32 * 1024]),
            offset: None,
            len: 0,
        })
    }
    fn byte(&mut self, at: u64) -> io::Result<u8> {
        let start = (at / self.block.len() as u64) * self.block.len() as u64;
        if self.offset != Some(start) {
            self.file.seek(SeekFrom::Start(start))?;
            self.len = (self.size - start).min(self.block.len() as u64) as usize;
            self.file.read_exact(&mut self.block[..self.len])?;
            self.offset = Some(start);
        }
        let index = (at - start) as usize;
        self.block
            .get(index)
            .copied()
            .filter(|_| index < self.len)
            .ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }
    fn row(&mut self) -> io::Result<Option<Row>> {
        let (mut depth, mut quoted, mut end) = (0u64, false, None);
        while let Some(at) = self.at.checked_sub(1) {
            self.at = at;
            let byte = self.byte(at)?;
            if byte == b'"' {
                let mut before = at;
                while let Some(previous) = before.checked_sub(1) {
                    if self.byte(previous)? != b'\\' {
                        break;
                    }
                    before = previous;
                }
                if (at - before) % 2 == 0 {
                    quoted = !quoted;
                }
                continue;
            }
            if quoted {
                continue;
            }
            match byte {
                b'}' => {
                    if depth == 0 {
                        end = Some(at + 1);
                    }
                    depth += 1;
                }
                b'{' => {
                    depth = depth.checked_sub(1).ok_or(io::ErrorKind::InvalidData)?;
                    if depth == 0 {
                        let end = end.ok_or(io::ErrorKind::InvalidData)?;
                        self.file.seek(SeekFrom::Start(at))?;
                        let data = BufReader::new((&mut self.file).take(end - at));
                        return Ok(Some(serde_json::from_reader(data)?));
                    }
                }
                _ => {}
            }
        }
        if depth != 0 || quoted {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(None)
    }
}
