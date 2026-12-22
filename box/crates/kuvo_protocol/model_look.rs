//! Looking for new models and agent versions because a person asked, not part of the frozen TS
//! export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/models/look: how the line under each list of models stands. Nothing is asked.
/// POST kuvo/models/look {provider?}: asks the agent whose list `provider` is in (none: every one
/// signed in here) for its models and its newest version. Answered as it starts, as GET says it;
/// `model.updated` says it ended. No turn is ever started.
///
/// `agents` has a line for each coding agent account by provider, `others` the one for every other
/// provider (OpenCode's), and `all` the one for a list with several agents' models. `rest` is what
/// a line says at rest; `news` what the last look or update says over it, until a list opened
/// after `newsAt` (absent: as long as it's there). `{ago}` in a line's words is how long ago
/// `since` (ms) is, on the client's clock from `at`, the box's. `short` is a line's title in two or
/// three words, where there's nothing to act on. An action's `id` `look` asks again. A `tone` or an
/// action's `id` a client doesn't know is drawn as plain words. `new`: the models listed since this
/// box started that weren't before.
///
/// POST kuvo/agents/check-updates {provider?}: asks for the newest version alone, and each
/// account row's `metadata.updateCheck` says how that goes.
///
/// POST kuvo/agents/early-versions {provider, do}: the early versions of an agent that has them,
/// for this computer alone. An early version is a copy of Kuvo's own, which all of that agent's
/// conversations there then run on: the program installed on the computer stays as it is. `on`:
/// its newest is an early one while that's ahead. `off`: the one in use stays until the installed
/// one reaches it. `get`: the newest early one, this once. `back`: the installed one again, and
/// off. The last two are an update as any other (`metadata.programUpdate`), and stop no running
/// turn.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let line = serde_json::json!({"object": {
        "tone": "string",
        "title": "string",
        "short?": "string",
        "detail?": "string",
        "since?": "number",
        "action?": {"object": {"id": "string", "label": "string", "providers": {"list": "string"}}}
    }});
    let lines = serde_json::json!({"object": {"rest": line, "news?": line, "newsAt?": "number"}});
    let look = serde_json::json!({"object": {
        "at": "number",
        "agents": {"map": lines},
        "others?": lines,
        "all?": lines,
        "new": {"list": {"object": {"providerID": "string", "id": "string", "at": "number"}}}
    }});
    let asked = serde_json::json!({"object": {"provider?": "string"}});
    for route in [
        serde_json::json!({"route": "GET kuvo/models/look", "feature": "models.look", "answers": {"200": look}}),
        serde_json::json!({"route": "POST kuvo/models/look", "feature": "models.look", "body": asked, "answers": {"200": look}}),
        serde_json::json!({"route": "POST kuvo/agents/check-updates", "feature": "agents.updates.check", "body": asked, "answers": {"200": {"object": {}}}}),
        serde_json::json!({"route": "POST kuvo/agents/early-versions", "feature": "agents.updates.early", "body": {"object": {"provider": "string", "do": "string"}}, "answers": {"200": {"object": {}}}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
