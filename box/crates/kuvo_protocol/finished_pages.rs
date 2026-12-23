//! Older rows of Activity's lists, read as they're scrolled to: not part of the frozen TS export.

use super::{Answers, Route, reply_fields::FINISHED};
use std::error::Error;

/// GET kuvo/work/background/:session/finished {before?, find?}: a bot's ended sessions after the
/// last one a client has, as `finished` in `kuvo/work/background/:session` lists them.
/// GET kuvo/work/subagents/:session/done {before?}: a conversation's subagents done, the same way.
///
/// `before` is that last row's time and id, `<ms>.<session>`: when a session started, when a
/// subagent ended (each list's order). `find`: only those with these words in their titles. `more`:
/// there are others after these.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let finished: serde_json::Value = serde_json::from_str(FINISHED)?;
    let done = serde_json::json!({"list": {"object": {
        "session": "string", "title": "string", "started": "number", "ended": "number",
        "state": {"oneOf": [{"literal": "finished"}, {"literal": "failed"}, {"literal": "stopped"}]},
        "model?": "string", "provider?": "string"
    }}});
    for (route, rows, shape) in [
        ("GET kuvo/work/background/:session/finished", "finished", finished),
        ("GET kuvo/work/subagents/:session/done", "done", done),
    ] {
        let route = serde_json::json!({"route": route, "feature": "work.finished.pages", "answers": {"200": {"object": {rows: shape, "more": "bool"}}}});
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
