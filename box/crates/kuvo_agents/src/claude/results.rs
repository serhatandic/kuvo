//! What a tool came back with, and Claude Code's own account of it (`tool_use_result`): a
//! command's output and notes, an edit's change, the pictures it brought back.

use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use serde_json::{Map, Value};

use crate::{
    file_change::{file_change, patch_change},
    output_tail::{OUTPUT_LIMIT, last_chars},
    pictures::{file_url, picture_data, picture_url},
    session::{ToolOutput, ToolState, TurnError},
};

use super::projection::items;

/// The finished state of a call to `native` with `raw` input (shown as `input`), and its
/// metadata (an edit's `files`).
pub(super) fn outcome(
    native: &str,
    raw: &Value,
    input: &Value,
    block: &Value,
    structured: Option<&Value>,
) -> (ToolState, Map<String, Value>) {
    let content = tool_text(&block["content"]);
    let mut text = if native == "Bash" {
        command_text(&content)
    } else {
        limited(content)
    };
    let mut pictures = tool_pictures(&block["content"], raw);
    let mut metadata = Map::new();
    // AskUserQuestion can return a selection or a denial. The latter lets
    // the turn continue without inventing an answer. Only our own receipt
    // means success, never a real denial or a different tool's failure.
    let posted = native == "AskUserQuestion" && text == crate::live_asks::QUESTION_POSTED;
    if block["is_error"] == true && !posted {
        let content = with_pictures(text.clone(), pictures);
        let message = if text.is_empty() {
            "The tool failed.".into()
        } else {
            text
        };
        let error = TurnError {
            kind: "tool".into(),
            message,
            status: None,
            limit: None,
        };
        let state = ToolState::Failed {
            input: input.clone(),
            content,
            error,
        };
        return (state, metadata);
    }
    let files = diffs(native, raw, structured);
    if !files.is_empty() {
        metadata.insert("files".into(), Value::Array(files));
    }
    if native == "Bash"
        && let Some(structured) = structured.filter(|value| value.is_object())
    {
        let stdout = structured["stdout"].as_str();
        if structured["isImage"] == true
            && let Some(picture) = stdout.and_then(|out| picture_url(out.trim()))
        {
            pictures.push(picture);
        } else if structured["isImage"] != true {
            let output = [stdout, structured["stderr"].as_str()]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if !output.is_empty() {
                text = structured["persistedOutputPath"]
                    .as_str()
                    .and_then(|saved| {
                        saved_command_text(saved, structured["stderr"].as_str().unwrap_or(""))
                    })
                    .unwrap_or_else(|| command_text(&output));
            }
        }
        let notes = [
            (structured["interrupted"] == true).then(|| "It was stopped.".to_owned()),
            structured["returnCodeInterpretation"]
                .as_str()
                .filter(|note| !note.is_empty())
                .map(str::to_owned),
            structured["persistedOutputPath"]
                .as_str()
                .filter(|path| !path.is_empty())
                .map(|path| format!("The rest of what it printed is in {path}.")),
        ];
        let notes = notes.into_iter().flatten().collect::<Vec<_>>();
        if !notes.is_empty() {
            text = std::iter::once(text)
                .filter(|text| !text.is_empty())
                .chain(notes)
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    let state = ToolState::Completed {
        input: input.clone(),
        content: with_pictures(text, pictures),
    };
    (state, metadata)
}

fn limited(mut text: String) -> String {
    if text.chars().count() > OUTPUT_LIMIT {
        text = text.chars().take(OUTPUT_LIMIT).collect::<String>() + "\n…";
    }
    text
}

/// A command's output kept to its end, as every agent's is: a long build's last lines are
/// where it got to (its error, its summary). A failure's first line (`Exit code 1`) stays.
fn command_text(text: &str) -> String {
    match text.split_once('\n') {
        Some((exit, rest)) if exit.starts_with("Exit code ") => {
            format!("{exit}\n{}", last_chars(rest, OUTPUT_LIMIT))
        }
        _ => last_chars(text, OUTPUT_LIMIT).to_owned(),
    }
}

/// The end of what a command printed, from the file Claude Code saved all of it in (its result
/// has only the start of a long output), then what it noted on stderr (`stderr`); none if the
/// file's gone.
fn saved_command_text(saved: &str, stderr: &str) -> Option<String> {
    let end = saved_end(saved)?;
    Some(if stderr.is_empty() {
        end
    } else {
        last_chars(&format!("{end}\n{stderr}"), OUTPUT_LIMIT).to_owned()
    })
}

/// The last [`OUTPUT_LIMIT`] characters of a result Claude Code saved whole (its
/// `persistedOutputPath`, never a path a command printed): only a file, where it keeps them
/// (`…/projects/<project>/<session>/tool-results/<file>`, links followed) or where Kuvo does
/// (`…/run/agents/tool-results/<conversation>/<file>`), and only its end read.
fn saved_end(path: &str) -> Option<String> {
    let path = fs::canonicalize(path).ok()?;
    let mut up = path.ancestors().skip(1).map(|folder| folder.file_name().unwrap_or_default());
    let up: [_; 4] = std::array::from_fn(|_| up.next().unwrap_or_default());
    let own = up[0] == "tool-results" && up[3] == "projects";
    if !own && up[1..] != ["tool-results", "agents", "run"] {
        return None;
    }
    // (Checked before it's opened too: a pipe's opening waits for a writer.)
    if !fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut file = fs::File::open(&path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() {
        return None;
    }
    // (A character is four bytes at most.)
    let from = opened.len().saturating_sub(OUTPUT_LIMIT as u64 * 4);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if from > 0 {
        // (Begun partway through a character, whose bytes are dropped.)
        let cut = text.len() - text.trim_start_matches('\u{FFFD}').len();
        text.drain(..cut);
    }
    Some(last_chars(&text, OUTPUT_LIMIT).to_owned())
}

fn with_pictures(text: String, pictures: Vec<ToolOutput>) -> Vec<ToolOutput> {
    std::iter::once(ToolOutput::Text(text))
        .chain(pictures)
        .collect()
}

pub(super) fn tool_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    items(content)
        .iter()
        .filter_map(|part| match part["type"].as_str() {
            Some("tool_reference") => Some(format!(
                "Loaded {}",
                part["tool_name"].as_str().unwrap_or("a tool")
            )),
            Some("search_result") => Some(
                [part["title"].as_str(), part["source"].as_str()]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" — "),
            ),
            Some("image" | "document") => None,
            _ => part["text"].as_str().map(str::to_owned),
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_pictures(content: &Value, raw: &Value) -> Vec<ToolOutput> {
    items(content)
        .iter()
        .filter_map(|part| match part["type"].as_str()? {
            "image" if part["source"]["type"] == "base64" => picture_data(
                part["source"]["data"].as_str()?,
                part["source"]["media_type"].as_str()?,
            ),
            "image" => picture_url(part["source"]["url"].as_str()?),
            "document" => {
                let path = raw["file_path"].as_str()?;
                Some(ToolOutput::File {
                    uri: file_url(path),
                    mime: "application/pdf".into(),
                    name: path.rsplit('/').next().map(str::to_owned),
                })
            }
            _ => None,
        })
        .collect()
}

/// What an edit did, from Claude Code's own account of it.
fn diffs(native: &str, raw: &Value, structured: Option<&Value>) -> Vec<Value> {
    if !matches!(native, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
        return Vec::new();
    }
    let structured = structured.unwrap_or(&Value::Null);
    let path = [
        &structured["filePath"],
        &raw["file_path"],
        &raw["notebook_path"],
    ]
    .into_iter()
    .find_map(Value::as_str)
    .unwrap_or_default();
    if path.is_empty() {
        return Vec::new();
    }
    if native == "Write" && structured["type"] == "create" {
        let content = structured["content"]
            .as_str()
            .or(raw["content"].as_str())
            .unwrap_or_default();
        return vec![file_change(path, None, Some(content))];
    }
    let hunks = items(&structured["structuredPatch"]);
    if !hunks.is_empty() {
        let patch = hunks
            .iter()
            .map(|hunk| {
                let lines = items(&hunk["lines"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                format!(
                    "@@ -{},{} +{},{} @@\n{lines}\n",
                    number(&hunk["oldStart"]),
                    number(&hunk["oldLines"]),
                    number(&hunk["newStart"]),
                    number(&hunk["newLines"]),
                )
            })
            .collect::<String>();
        return vec![patch_change(path, &patch, None)];
    }
    if let Some(original) = structured["originalFile"].as_str()
        && Path::new(path).exists()
    {
        let now = fs::read_to_string(path).unwrap_or_default();
        return vec![file_change(path, Some(original), Some(&now))];
    }
    if native == "NotebookEdit"
        && (structured["old_source"].is_string() || structured["new_source"].is_string())
    {
        return vec![file_change(
            path,
            Some(structured["old_source"].as_str().unwrap_or_default()),
            Some(structured["new_source"].as_str().unwrap_or_default()),
        )];
    }
    Vec::new()
}

fn number(value: &Value) -> String {
    match value {
        Value::Number(number) => number.to_string(),
        other => other.as_str().unwrap_or("undefined").to_owned(),
    }
}
