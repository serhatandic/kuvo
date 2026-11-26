//! A single tool-free answer, in a temporary folder and without a native conversation.

use super::{diagnostic::redact, program::Program};
use crate::session::ModelRef;
use kuvo_os::process::{Priority, Spawn, Stdio};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    thread,
    time::{Duration, Instant},
};

pub(super) async fn answer(
    program: Program,
    prompt: String,
    model: Option<ModelRef>,
) -> io::Result<String> {
    tokio::task::spawn_blocking(move || run(program, &prompt, model.as_ref())).await?
}

fn run(program: Program, prompt: &str, model: Option<&ModelRef>) -> io::Result<String> {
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
        if Instant::now() >= deadline {
            child.stop(Duration::from_secs(1), |_| {})?;
            let _ = writer.join();
            let _ = reader.join();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Claude Code took too long to answer.",
            ));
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
        Ok(text.into())
    } else {
        Err(io::Error::other(if text.is_empty() {
            "Claude Code couldn't answer.".into()
        } else {
            redact(text)
        }))
    }
}
