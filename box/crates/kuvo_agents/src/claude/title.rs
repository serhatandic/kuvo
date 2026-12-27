//! Claude Code can append an ai-title without sending a stream event. Read the ends of
//! this account's current transcript. A partial last write is harmless.
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub(super) fn read(config: &Path, directory: &Path, native: &str) -> Option<String> {
    const WINDOW: u64 = 256 * 1024;
    let path = crate::native_carry::claude_place(config, directory, &format!("{native}.jsonl"))?;
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(WINDOW);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    (&mut file).take(WINDOW).read_to_end(&mut bytes).ok()?;
    latest(&bytes, native).or_else(|| {
        // A large tool result or answer may follow a title made alongside the first prompt.
        if start == 0 {
            return None;
        }
        file.rewind().ok()?;
        bytes.clear();
        file.take(WINDOW).read_to_end(&mut bytes).ok()?;
        latest(&bytes, native)
    })
}

fn latest(tail: &[u8], native: &str) -> Option<String> {
    tail.rsplit(|b| *b == b'\n')
        .filter(|line| line.len() <= 4096)
        .find_map(|line| {
            let record: Value = serde_json::from_slice(line).ok()?;
            if record["type"] != "ai-title" || record["sessionId"] != native {
                return None;
            }
            let title = record["aiTitle"].as_str()?.trim();
            (!title.is_empty() && title.chars().count() <= 120 && !title.chars().any(char::is_control))
                .then(|| title.to_owned())
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_latest_complete_native_title_of_this_conversation_counts() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let session = "ea816eb8-2078-4254-9607-5388e0b59231";
        let path = crate::native_carry::claude_place(home, home, &format!("{session}.jsonl")).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!(
                "{}\n{}",
                "x".repeat(300_000),
                r#"{"type":"ai-title","aiTitle":"First"}
{"type":"ai-title","aiTitle":"Plum pie recipe","sessionId":"ea816eb8-2078-4254-9607-5388e0b59231"}
{"type":"ai-title","aiTitle":"Other","sessionId":"another"}
{"type":"user","aiTitle":"Ignore"}
{"type":"ai-title","aiTitle":"Incomplete"#
            ),
        )
        .unwrap();
        assert_eq!(super::read(home, home, session).as_deref(), Some("Plum pie recipe"));
    }
}
