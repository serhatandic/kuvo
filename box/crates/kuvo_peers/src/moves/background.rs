use std::path::Path;

use serde::Deserialize;

use crate::reach::Millis;

const WORK_LIMIT: Millis = 6 * 3_600_000;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Work {
    commands: Vec<Command>,
    subagents: Vec<Helper>,
    tasks: Vec<Helper>,
}

#[derive(Deserialize)]
struct Command {
    #[serde(default)]
    command: String,
    started: Millis,
}

#[derive(Deserialize)]
struct Helper {
    since: Millis,
}

/// Commands and helpers on the source would be interrupted by a move.
pub(super) fn refusal<'a>(
    run: &Path,
    sessions: impl IntoIterator<Item = &'a str>,
    name: &str,
    now: Millis,
) -> Option<String> {
    let kept = kuvo_store::background::kept::<Work>(&run.join(kuvo_store::background::FOLDER));
    let counts = sessions.into_iter().flat_map(|session| {
        kept.iter().filter(move |((_, of), _)| of == session).map(|(_, work)| work)
    });
    let live = |at| now.saturating_sub(at) < WORK_LIMIT;
    let mut commands = 0;
    let mut helpers = 0;
    for work in counts {
        commands += work.commands.iter().filter(|job| live(job.started)).count();
        helpers += work
            .subagents
            .iter()
            .chain(&work.tasks)
            .filter(|job| live(job.since))
            .count();
    }
    let active = [
        work_count(commands, "a command", "commands"),
        work_count(helpers, "a subagent", "subagents"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    (!active.is_empty()).then(|| {
        format!(
            "{name} has {} running. Wait for it to finish, or stop it, then move {name}.",
            active.join(" and ")
        )
    })
}

fn work_count(count: usize, one: &str, many: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(one.into()),
        _ => Some(format!("{count} {many}")),
    }
}

pub(super) fn commands(run: &Path, sessions: &[String], now: Millis) -> (Vec<serde_json::Value>, usize) {
    let kept = kuvo_store::background::kept::<Work>(&run.join(kuvo_store::background::FOLDER));
    let mut stops = Vec::new();
    let mut count = 0;
    for ((_, id), work) in kept {
        if !sessions.contains(&id) {
            continue;
        }
        for command in work.commands {
            if now.saturating_sub(command.started) < WORK_LIMIT && !command.command.is_empty() {
                count += 1;
                if stops.len() < 20 {
                    let mut text = command.command;
                    if text.len() > 160 {
                        text.truncate(text.floor_char_boundary(157));
                        text.push('…');
                    }
                    stops.push(serde_json::json!({"session":id,"command":text}));
                }
            }
        }
    }
    (stops, count)
}
