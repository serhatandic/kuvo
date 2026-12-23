//! A single tool-free answer, in a temporary folder and without a native conversation.

use super::{diagnostic::redact, program::Program};
use crate::{
    generate::{OneOff, stopped},
    session::{ModelRef, Usage},
};
use kuvo_os::process::{Priority, Spawn, Stdio};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(super) async fn answer(
    program: Program,
    prompt: String,
    model: Option<ModelRef>,
    stop: CancellationToken,
) -> io::Result<OneOff> {
    tokio::task::spawn_blocking(move || run(program, &prompt, model.as_ref(), &stop)).await?
}

fn run(
    program: Program,
    prompt: &str,
    model: Option<&ModelRef>,
    stop: &CancellationToken,
) -> io::Result<OneOff> {
    if stop.is_cancelled() {
        return Err(stopped());
    }
    let env = program.environment(true);
    let executable = program
        .executable(&env)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Claude Code isn't installed."))?;
    let scratch = program.scratch();
    kuvo_store::files::private_folder(&scratch)?;
    let folder = tempfile::tempdir_in(scratch)?;
    let mut spawn = Spawn::new(executable.path(), env);
    spawn.executable = executable;
    spawn.priority = Priority::Background;
    spawn.cwd = Some(folder.path().to_owned());
    spawn.stdin = Stdio::Pipe;
    spawn.stdout = Stdio::Pipe;
    spawn.args = [
        "--print",
        "--output-format",
        "json",
        "--max-turns",
        "1",
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--no-session-persistence",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(model) = model
        .map(|model| model.id.as_str())
        .or(Some("haiku"))
        .filter(|model| *model != "default")
    {
        spawn.args.extend(["--model".into(), model.into()]);
    }
    if let Some(effort) = model.and_then(|model| model.variant.as_deref()) {
        spawn.args.extend(["--effort".into(), effort.into()]);
    }
    let mut child = spawn.spawn()?;
    let mut stdin = child.stdin.take().expect("requested stdin");
    let stdout = child.stdout.take().expect("requested stdout");
    let prompt = prompt.to_owned();
    let writer = thread::spawn(move || stdin.write_all(prompt.as_bytes()));
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(1_000_001).read_to_end(&mut bytes)?;
        if bytes.len() > 1_000_000 {
            return Err(io::Error::other("Claude Code sent too much answer output."));
        }
        Ok::<_, io::Error>(bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    while !child.has_exited()? {
        let late = Instant::now() >= deadline;
        if late || stop.is_cancelled() {
            child.stop(Duration::from_secs(1), |_| {})?;
            let _ = writer.join();
            let _ = reader.join();
            return Err(if late {
                io::Error::new(io::ErrorKind::TimedOut, "Claude Code took too long to answer.")
            } else {
                stopped()
            });
        }
        thread::sleep(Duration::from_millis(20));
    }
    let status = child.wait()?;
    writer
        .join()
        .map_err(|_| io::Error::other("Claude Code's input stopped."))??;
    let bytes = reader
        .join()
        .map_err(|_| io::Error::other("Claude Code's output stopped."))??;
    let result: Value = serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::other("Claude Code stopped before it answered."))?;
    let text = result["result"].as_str().unwrap_or_default().trim();
    if status.success() && result["subtype"] == "success" && result["is_error"] != true {
        Ok(OneOff { text: text.into(), usage: used(&result["usage"]) })
    } else {
        Err(io::Error::other(if text.is_empty() {
            "Claude Code couldn't answer.".into()
        } else {
            redact(text)
        }))
    }
}

fn used(usage: &Value) -> Option<Usage> {
    let count = |key: &str| usage[key].as_u64();
    Some(Usage {
        input: count("input_tokens")?,
        output: count("output_tokens")?,
        reasoning: 0,
        cache_read: count("cache_read_input_tokens").unwrap_or(0),
        cache_write: count("cache_creation_input_tokens").unwrap_or(0),
        cost: None,
        model: None,
    })
}
