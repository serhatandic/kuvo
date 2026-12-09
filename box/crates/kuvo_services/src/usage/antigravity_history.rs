//! Antigravity's bounded generation metadata, decoded without opening reply bodies.
use super::native_logs::{Counts, Observation};
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
const MAX_BLOB: usize = 1_048_576;
const SAFE: u64 = 9_007_199_254_740_991;
enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}
fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0;
    for i in 0..10 {
        let byte = *bytes.get(*at)?;
        *at += 1;
        if i == 9 && byte & 0x7f > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << (i * 7);
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}
fn field(mut bytes: &[u8], wanted: u64) -> Option<Field<'_>> {
    while !bytes.is_empty() {
        let mut at = 0;
        let tag = varint(bytes, &mut at)?;
        let number = tag >> 3;
        if number == 0 || number > u32::MAX as u64 {
            return None;
        }
        let found = match tag & 7 {
            0 => Some(Field::Number(varint(bytes, &mut at)?)),
            2 => {
                let len: usize = varint(bytes, &mut at)?.try_into().ok()?;
                let end = at.checked_add(len)?;
                let body = bytes.get(at..end)?;
                at = end;
                Some(Field::Bytes(body))
            }
            1 => {
                at = at.checked_add(8)?;
                None
            }
            5 => {
                at = at.checked_add(4)?;
                None
            }
            _ => return None,
        };
        if at > bytes.len() {
            return None;
        }
        if number == wanted && found.is_some() {
            return found;
        }
        bytes = &bytes[at..];
    }
    None
}
fn bytes(data: &[u8], n: u64) -> Option<&[u8]> {
    match field(data, n)? {
        Field::Bytes(v) => Some(v),
        _ => None,
    }
}
fn integer(data: &[u8], n: u64) -> Option<u64> {
    match field(data, n)? {
        Field::Number(v) => Some(v),
        _ => None,
    }
}
fn text(data: &[u8], n: u64) -> Option<String> {
    let text = std::str::from_utf8(bytes(data, n)?).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
fn timestamp(data: &[u8]) -> Option<i64> {
    let seconds = integer(data, 1)?;
    if seconds == 0 || seconds > SAFE / 1000 {
        return None;
    }
    (seconds * 1000).try_into().ok()
}
/// The first step a generation produced. agy numbers generations and steps
/// apart (generations 0-4 were steps 1, 8, 15, 22 and 27), and writes the
/// steps a generation made in the outer field 2, as packed varints.
fn first_step(data: &[u8]) -> Option<u64> {
    if data.len() > MAX_BLOB {
        return None;
    }
    match field(data, 2)? {
        Field::Number(step) => Some(step),
        Field::Bytes(packed) => varint(packed, &mut 0),
    }
}
fn step_time(step: &[u8]) -> Option<i64> {
    (step.len() <= MAX_BLOB).then_some(())?;
    bytes(step, 1).and_then(timestamp)
}
pub fn generation(
    data: &[u8],
    step: Option<&[u8]>,
    session: &str,
    index: u64,
) -> Option<Observation> {
    if data.len() > MAX_BLOB {
        return None;
    }
    let wrapped = bytes(data, 1)?;
    let usage = bytes(wrapped, 4)?;
    let system = integer(usage, 1).unwrap_or(0);
    let input = integer(usage, 2).unwrap_or(0);
    let output = integer(usage, 3).unwrap_or(0);
    let cache = integer(usage, 5).unwrap_or(0);
    let prompt = system.checked_add(input)?;
    let processed = prompt.checked_add(output)?.checked_add(cache)?;
    if processed > SAFE || processed == 0 {
        return None;
    }
    let id = text(wrapped, 19).map(|id| id.strip_suffix("-tiered").unwrap_or(&id).to_owned());
    let label = text(wrapped, 21);
    let generated = input != 0 || output != 0 || cache != 0;
    if !generated && (id.is_none() && label.is_none() || prompt == 0) {
        return None;
    }
    let at = bytes(wrapped, 9)
        .and_then(|t| bytes(t, 4))
        .and_then(timestamp)
        .or_else(|| {
            step.and_then(step_time)
        })?;
    let (model, alternate) = if id.as_deref().is_some_and(|id| id.ends_with("-default")) {
        (label.or_else(|| id.clone()), id)
    } else {
        (id.or_else(|| label.clone()), label)
    };
    Some(Observation {
        at,
        session: Some(session.into()),
        model,
        pricing_model: alternate,
        counts: Counts {
            input: prompt,
            output,
            cache_read: cache,
            ..Default::default()
        },
        billed: None,
        call: Some(index.to_string()),
        message: None,
        request: None,
        sidechain: false,
        has_speed: false,
    })
}
/// There is no row modification clock in this maker DB; a changed channel is
/// read in small keyed pages. Unchanged channel stamps never open SQLite.
pub fn read(
    db: &Connection,
    session: &str,
    since: i64,
    mut take: impl FnMut(u64, Observation) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let read = db.unchecked_transaction()?;
    let supported: bool = read.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='gen_metadata')",
        [],
        |r| r.get(0),
    )?;
    if !supported {
        return Ok(());
    }
    let steps: bool = read.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('steps') WHERE name='metadata')",
        [],
        |r| r.get(0),
    )?;
    let mut query = read.prepare(
        "SELECT idx, CASE WHEN length(data)<=1048576 THEN data END FROM gen_metadata WHERE idx>? AND data IS NOT NULL ORDER BY idx LIMIT 8",
    )?;
    let mut step_query = steps
        .then(|| {
            read.prepare(
                "SELECT CASE WHEN length(metadata)<=1048576 THEN metadata END FROM steps WHERE idx=?",
            )
        })
        .transpose()?;
    let mut index = -1i64;
    loop {
        let mut rows = query.query([index])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let next: i64 = row.get(0)?;
            if next <= index {
                return Err("Invalid Antigravity generation index".into());
            }
            index = next;
            count += 1;
            // Get only the bounded blobs of this generation.
            let data: Option<Vec<u8>> = row.get(1)?;
            // Its time, when it has none of its own, is the time of the
            // step it produced; only where that isn't there (an older agy
            // without the list) the step that shares its number.
            let step: Option<Vec<u8>> = match step_query.as_mut() {
                Some(steps) => {
                    let mut at = |idx: i64| -> rusqlite::Result<Option<Vec<u8>>> {
                        Ok(steps.query_row([idx], |r| r.get(0)).optional()?.flatten())
                    };
                    let produced = match data.as_deref().and_then(first_step).and_then(|s| i64::try_from(s).ok()) {
                        Some(idx) => at(idx)?.filter(|step| step_time(step).is_some()),
                        None => None,
                    };
                    match produced {
                        Some(step) => Some(step),
                        None => at(next)?,
                    }
                }
                None => None,
            };
            if let Some(event) = data
                .as_ref()
                .and_then(|blob| generation(blob, step.as_deref(), session, index as u64))
                .filter(|e| e.at >= since)
            {
                take(index as u64, event)?;
            }
        }
        if count < 8 {
            break;
        }
    }
    drop(query);
    drop(step_query);
    read.commit()?;
    Ok(())
}
pub fn database_session(path: &Path) -> Option<&str> {
    path.file_stem()?.to_str().filter(|s| !s.is_empty())
}
#[cfg(test)]
mod parity_corpus {
    use super::*;
    use serde_json::Value;
    #[test]
    fn a_wal_commit_during_a_read_leaves_a_complete_snapshot_and_changes_the_next_stamp() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/usage/antigravity-blobs.json"
        ))
        .unwrap();
        let first = hex::decode(fixture["cases"][0]["hex"].as_str().unwrap()).unwrap();
        let second = hex::decode(fixture["cases"][2]["hex"].as_str().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.db");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY,data BLOB)").unwrap();
        writer
            .execute(
                "INSERT INTO gen_metadata VALUES(?,?)",
                rusqlite::params![0, first],
            )
            .unwrap();
        let before = crate::usage::engine_index::stamp(&path).unwrap().unwrap();
        let reader = crate::usage::engine_index::open_maker(&path).unwrap();
        let mut seen = vec![];
        read(&reader, "fixture", 0, |idx, event| {
            seen.push((idx, event.at));
            if idx == 0 {
                writer.execute(
                    "INSERT INTO gen_metadata VALUES(?,?)",
                    rusqlite::params![1, &second],
                )?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 1);
        let after = crate::usage::engine_index::stamp(&path).unwrap().unwrap();
        assert!(before != after);
        seen.clear();
        read(&reader, "fixture", 0, |idx, event| {
            seen.push((idx, event.at));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.iter().map(|(idx, _)| *idx).collect::<Vec<_>>(), [0, 1]);
        let cutoff = seen.iter().map(|(_, at)| *at).max().unwrap() + 1;
        read(&reader, "fixture", cutoff, |_, _| {
            panic!("an old generation survived the cutoff")
        })
        .unwrap();
    }
    fn tag(out: &mut Vec<u8>, mut value: u64) {
        while value >= 0x80 {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }
    fn message(number: u64, body: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        tag(&mut out, number << 3 | 2);
        tag(&mut out, body.len() as u64);
        out.extend_from_slice(body);
        out
    }
    fn number(number: u64, value: u64) -> Vec<u8> {
        let mut out = vec![];
        tag(&mut out, number << 3);
        tag(&mut out, value);
        out
    }
    /// A generation with no time of its own: usage, a model, and (when given)
    /// the steps it produced, packed in the outer field 2 as agy writes them.
    fn untimed_generation(steps: Option<&[u64]>) -> Vec<u8> {
        let usage = [number(2, 100), number(3, 10)].concat();
        let wrapped = [message(4, &usage), message(19, b"claude-sonnet")].concat();
        let mut out = vec![];
        if let Some(steps) = steps {
            let mut packed = vec![];
            for step in steps {
                tag(&mut packed, *step);
            }
            out.extend(message(2, &packed));
        }
        out.extend(message(1, &wrapped));
        out
    }
    fn step_at(seconds: u64) -> Vec<u8> {
        message(1, &number(1, seconds))
    }
    fn times(generations: &[(i64, Vec<u8>)], steps: &[(i64, Vec<u8>)]) -> Vec<(u64, i64)> {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY,data BLOB);
             CREATE TABLE steps(idx INTEGER PRIMARY KEY,metadata BLOB);",
        )
        .unwrap();
        for (idx, data) in generations {
            db.execute("INSERT INTO gen_metadata VALUES(?,?)", rusqlite::params![idx, data])
                .unwrap();
        }
        for (idx, metadata) in steps {
            db.execute("INSERT INTO steps VALUES(?,?)", rusqlite::params![idx, metadata])
                .unwrap();
        }
        let mut seen = vec![];
        read(&db, "fixture", 0, |idx, event| {
            seen.push((idx, event.at));
            Ok(())
        })
        .unwrap();
        seen
    }
    #[test]
    fn a_generation_is_timed_by_the_step_it_produced_not_the_step_sharing_its_index() {
        let t0 = 1_796_830_794;
        let seen = times(
            &[(1, untimed_generation(Some(&[8])))],
            &[(1, step_at(t0)), (8, step_at(t0 + 40))],
        );
        assert_eq!(seen, [(1, (t0 as i64 + 40) * 1000)]);
    }
    #[test]
    fn a_generation_without_its_step_list_keeps_the_step_at_its_own_index() {
        let t0 = 1_796_830_794;
        let seen = times(
            &[(1, untimed_generation(None))],
            &[(1, step_at(t0)), (8, step_at(t0 + 40))],
        );
        assert_eq!(seen, [(1, t0 as i64 * 1000)]);
        // (Or where the step it names isn't there.)
        let seen = times(&[(1, untimed_generation(Some(&[9])))], &[(1, step_at(t0)), (8, step_at(t0 + 40))]);
        assert_eq!(seen, [(1, t0 as i64 * 1000)]);
    }
    #[test]
    fn bounded_generation_fixture() {
        let raw: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/usage/antigravity-blobs.json"
        ))
        .unwrap();
        for (index, case) in raw["cases"].as_array().unwrap().iter().enumerate() {
            let blob = hex::decode(case["hex"].as_str().unwrap()).unwrap();
            let step = case["stepHex"]
                .as_str()
                .map(|raw| hex::decode(raw).unwrap());
            let got = generation(&blob, step.as_deref(), "fixture", index as u64);
            if case["expected"].is_null() {
                assert!(got.is_none(), "{}", case["name"]);
                continue;
            }
            let expected = &case["expected"];
            let got = got.unwrap_or_else(|| panic!("{}", case["name"]));
            assert_eq!(
                got.counts.input,
                expected["inputTokens"].as_u64().unwrap(),
                "{}",
                case["name"]
            );
            assert_eq!(
                got.counts.output,
                expected["outputTokens"].as_u64().unwrap(),
                "{}",
                case["name"]
            );
            assert_eq!(
                got.counts.cache_read,
                expected["cacheReadTokens"].as_u64().unwrap(),
                "{}",
                case["name"]
            );
            assert_eq!(
                got.at,
                expected["timestampSeconds"].as_i64().unwrap() * 1000,
                "{}",
                case["name"]
            );
            let id = expected["modelID"].as_str();
            let label = expected["label"].as_str();
            let name = if id.is_some_and(|id| id.ends_with("-default")) {
                label.or(id)
            } else {
                id.or(label)
            }
            .map(|n| n.strip_suffix("-tiered").unwrap_or(n));
            assert_eq!(got.model.as_deref(), name, "{}", case["name"]);
        }
    }

    #[test]
    fn shared_blob_size_limits_keep_embedded_time_and_inclusive_cap() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/usage/antigravity-blobs.json"
        ))
        .unwrap();
        let mut events = vec![];
        for (index, row) in fixture["bounded"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let case = &fixture["cases"][row["case"].as_u64().unwrap() as usize];
            let mut data = hex::decode(case["hex"].as_str().unwrap()).unwrap();
            let mut step = case["stepHex"]
                .as_str()
                .map(|hex| hex::decode(hex).unwrap());
            if let Some(size) = row["dataBytes"].as_u64() {
                data.resize(size as usize, 0);
            }
            if let Some(size) = row["stepBytes"].as_u64() {
                step.get_or_insert_with(Vec::new).resize(size as usize, 0);
            }
            if let Some(event) = generation(&data, step.as_deref(), "fixture", index as u64) {
                events.push(event);
            }
        }
        assert_eq!(
            events.len(),
            fixture["bounded"]["events"].as_u64().unwrap() as usize
        );
        assert_eq!(
            events.iter().map(|e| e.counts.processed()).sum::<u64>(),
            fixture["bounded"]["tokens"].as_u64().unwrap()
        );
    }
}
