//! The commands agents left running (the bars over the composer): what a coding agent's printed
//! (`kuvo/agents/api/shell/<id>/output`), and Stop on one (`kuvo/shell/<id>/stop`).

use http::StatusCode;
use kuvo_agents::background::Background;
use kuvo_protocol::routes::{
    get_kuvo_agents_api_shell_id_output as output, post_kuvo_shell_id_stop as stop,
};
use super::typed;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use percent_encoding::percent_decode_str;
use serde_json::json;

fn command_of<T>(call: &kuvo_server::RouteCall<T>) -> Result<String, Refusal> {
    let given = call.param("id").unwrap_or_default();
    percent_decode_str(given)
        .decode_utf8()
        .map(|id| id.into_owned())
        .map_err(|_| Refusal::new(StatusCode::NOT_FOUND, "No such command."))
}

/// A query's value, as `URLSearchParams.get` reads it.
fn query<'a>(path: &'a str, name: &str) -> Option<std::borrow::Cow<'a, str>> {
    let (_, query) = path.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then(|| percent_decode_str(value).decode_utf8_lossy())
    })
}

pub(crate) fn register(commands: Background, routes: &mut Registry) {
    let printed = commands.clone();
    routes.register::<output::Spec, _, _>(Access::Any, move |call| {
        let commands = printed.clone();
        async move {
            let id = command_of(&call)?;
            let path = &call.request.path;
            let cursor = query(path, "cursor")
                .and_then(|cursor| cursor.parse().ok())
                .unwrap_or(0);
            let limit = query(path, "limit").and_then(|limit| limit.parse().ok());
            let read = commands
                .output(&id, cursor, limit)
                .await
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "No such command."))?;
            let directory = std::env::current_dir().unwrap_or_default();
            Ok(RouteReply::json::<200>(typed(json!({
                "location": { "directory": directory.display().to_string() },
                "data": { "output": read.output, "cursor": read.cursor, "size": read.size },
            }))?))
        }
    });
    routes.register::<stop::Spec, _, _>(Access::Any, move |call| {
        let commands = commands.clone();
        async move {
            let id = command_of(&call)?;
            let stopped = |how: &str| typed(json!({ "stopped": how })).map(RouteReply::json::<200>);
            let gone = || Err(Refusal::new(StatusCode::NOT_FOUND, ""));
            // (A coding agent's command has no process of its own to signal: its agent stops it.)
            match commands.command(&id) {
                Some(command) if command.running && commands.stop(&id).await => stopped("removed"),
                // Never by stopping its conversation or a process guessed to be it.
                _ if commands.is_agent_task(&id) => Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "Kuvo can’t stop just one of this agent’s background tasks. Ask the agent to stop it.",
                )),
                _ => gone(),
            }
        }
    });
}
