//! The Rust box's quiet line for a computer that isn't answering (#994), not part of the frozen
//! TS export.

use super::{Answers, Route};
use std::error::Error;

/// GET kuvo/computers/stale?zone=<IANA name>[&computer=<key>&seen=failed|slow|never&since=<ms>&tried=1]
///
/// A page showing another computer's data keeps the last it read and asks this box for the one
/// line it says while that computer isn't answering. With `computer`, that computer's line from
/// what the client saw (`seen`), when its data is from (`since`, Unix ms) and whether Try Again
/// just failed (`tried`); without, a line for each computer this box knows is away, its data from
/// when it was last heard from. Every word is the box's, times on the `zone`'s clock.
///
/// `state`: `offline` (this box knows it's away: `writes` is false, and the page's controls that
/// change that computer are off), `updating` (a read still on its way: no button), `failed` (a
/// refresh failed: controls stay on, the revision guard refuses an edit made on old data) or
/// `unreached` (nothing read yet: the page's empty state, `title` and `detail`). A state a newer box
/// adds is drawn as its words, with controls as `writes` says. `retry`, `retrying` and `tried` are
/// Try Again's words, its words while it's under way, and the words after it failed again.
/// `short`, where given, is the line for a row that already names the computer and changes
/// nothing ("Offline · data from 09:53").
///
/// `away`, for one this box knows is away, is how the computer's own page says it: `line` under its
/// name ("Not answering since 14:05. This is how it was then."), and `check`, what to look at there
/// with its button's words (`retry`); without `check` nothing is wrong with it. An older box says
/// neither.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    answers.routes.push(serde_json::from_value::<Route>(serde_json::json!({
        "route": "GET kuvo/computers/stale",
        "feature": "computers.stale",
        "answers": {
            "200": {"object": {
                "lines": {"list": {"object": {
                    "computer": "string",
                    "name": "string",
                    "state": "string",
                    "words": "string",
                    "short?": "string",
                    "writes": "bool",
                    "retry?": "string",
                    "retrying?": "string",
                    "tried?": "string",
                    "title?": "string",
                    "detail?": "string",
                    "away?": {"object": {
                        "line": "string",
                        "check?": {"object": {"title": "string", "words": "string", "retry": "string"}}
                    }}
                }}}
            }},
            "400": {"object": {"message": "string"}},
            "404": {"object": {"message": "string"}}
        }
    }))?);
    Ok(())
}
