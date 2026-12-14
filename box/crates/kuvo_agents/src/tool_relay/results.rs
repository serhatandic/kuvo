//! Bound what goes into the conversation, after the tool has applied the caller's permissions.
//! A file contains only what that call would have returned, never arguments or MCP metadata.
use super::ToolRelay;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

// Leave room for the path and framing. Byte counts are conservative for most prose. Give
// punctuation, digits and multibyte text extra weight for schemas, IDs and dense scripts.
const LIMIT: usize = 4_800;
const PREVIEW: usize = 3_800;

fn cost(byte: u8) -> usize {
    if byte.is_ascii_alphabetic() || byte.is_ascii_whitespace() {
        1
    } else {
        2
    }
}

fn fits(text: &str) -> bool {
    text.len() <= LIMIT && text.bytes().map(cost).sum::<usize>() <= LIMIT
}

fn portion(text: &str, budget: usize, end: bool) -> &str {
    let mut left = budget;
    let mut take = |b: &u8| {
        let Some(rest) = left.checked_sub(cost(*b)) else {
            return false;
        };
        left = rest;
        true
    };
    if end {
        let size = text.bytes().rev().take_while(&mut take).count();
        &text[text.ceil_char_boundary(text.len() - size)..]
    } else {
        let size = text.bytes().take_while(take).count();
        &text[..text.floor_char_boundary(size)]
    }
}

fn preview(tool: &str, text: &str) -> String {
    if tool == "find_tools" {
        // Keep a name lookup usable as JSON even if other matches overflow the budget.
        if let Some(line) = text.lines().next()
            && let Ok(mut tools) = serde_json::from_str::<Vec<Value>>(line)
        {
            while !tools.is_empty() {
                let definitions = serde_json::to_string(&tools).unwrap_or_default();
                if fits(&definitions) {
                    return format!("{definitions}\nMore matches in the file.");
                }
                tools.pop();
            }
        } else {
            // Even the last tool should be discoverable without opening the file.
            let names = text
                .lines()
                .map_while(|line| line.split_once(": ").map(|(name, _)| name))
                .collect::<Vec<_>>()
                .join(", ");
            if !names.is_empty() && fits(&names) {
                return format!("{names}\nAsk find_tools by name for arguments.");
            }
        }
    }
    // Keep the opening request and the latest exchange. Lists keep their instructions at
    // the end (next page, filters, missing providers). Never join two partial rows.
    let tail = match tool {
        "read_conversation" => 3_000,
        "kuvo_help" => 1_300,
        "list_agents" | "list_sessions" | "list_projects" | "list_models" | "queue_list"
        | "queue_show" | "vault_items" | "vault_run" => 600,
        _ => 0,
    };
    let head = portion(text, PREVIEW - tail, false);
    let head = head
        .rsplit_once('\n')
        .map(|(a, _)| a)
        .filter(|a| a.len() >= head.len() / 2)
        .unwrap_or(head);
    if tail == 0 {
        return format!("{head}\n[…]");
    }
    let end = portion(text, tail, true);
    let end = end
        .split_once('\n')
        .map(|(_, b)| b)
        .filter(|b| b.len() >= end.len() / 2)
        .unwrap_or(end);
    format!("{head}\n[…]\n{end}")
}

fn save(folder: &Path, data: &[u8], plain: bool, clean: bool) -> io::Result<PathBuf> {
    kuvo_store::files::private_folder(folder)?;
    if clean && let Ok(entries) = fs::read_dir(folder) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("answer-")
                && let Ok(modified) = entry.metadata().and_then(|meta| meta.modified())
                && modified
                    .elapsed()
                    .is_ok_and(|age| age >= Duration::from_secs(86_400))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let mut file = tempfile::Builder::new()
        .prefix("answer-")
        .rand_bytes(24)
        .suffix(if plain { ".txt" } else { ".json" })
        .tempfile_in(folder)?;
    file.write_all(data)?;
    file.into_temp_path().keep().map_err(|error| error.error)
}

impl ToolRelay {
    pub(super) async fn shorten(&self, tool: &str, result: &mut Value) {
        let Some(folder) = self.0.record.as_deref().and_then(Path::parent) else {
            return;
        };
        let content = result["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let single = result.get("structuredContent").is_none() && content.len() == 1;
        // A requested screenshot is already one visual input. Don't count its base64 as text.
        if single && content[0]["type"] == "image" {
            return;
        }
        let plain = single && content[0]["type"] == "text";
        let data = if plain {
            let Some(text) = content[0]["text"].as_str() else {
                return;
            };
            if fits(text) {
                return;
            }
            let Value::String(data) = result["content"][0]["text"].take() else {
                return;
            };
            data
        } else {
            // Integration results may duplicate their text as structuredContent, or split
            // it across many blocks. Budget them together and retain their structure on disk.
            #[derive(serde::Serialize)]
            struct Blocks<'a> {
                content: &'a [Value],
                #[serde(rename = "structuredContent", skip_serializing_if = "Option::is_none")]
                structured: Option<&'a Value>,
            }
            let blocks = Blocks {
                content,
                structured: result.get("structuredContent"),
            };
            let Ok(data) = serde_json::to_string(&blocks) else {
                return;
            };
            if fits(&data) {
                return;
            }
            if let Some(map) = result.as_object_mut() {
                map.remove("structuredContent");
            }
            data
        };
        let short = preview(tool, &data);
        let folder = folder.join("tool-results");
        let clean = {
            let mut state = self.state();
            let due = state
                .last_result_cleanup
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(3600));
            if due {
                state.last_result_cleanup = Some(Instant::now());
            }
            due
        };
        let saved =
            tokio::task::spawn_blocking(move || save(&folder, data.as_bytes(), plain, clean)).await;
        let note = match saved {
            Ok(Ok(file)) => format!(
                "Full result on this computer (temporary file):\n{}",
                file.display()
            ),
            _ => "Only part is shown. Kuvo couldn't save the full result.".to_owned(),
        };
        result["content"] = json!([{"type":"text","text":format!("{short}\n\n{note}")}]);
    }
}
