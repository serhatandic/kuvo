//! The installed app's own updates on Windows and Linux, which its computer's updater does. Not part of the frozen
//! TS export.

use super::{Answers, remove_kuvo::field};
use std::error::Error;

/// GET and POST kuvo/box/app and its events, `update`: how the app installed here stands, where its updater updates it
/// (Windows and Linux; a Mac's app updates itself). `installed` is the version that opens; `waiting`,
/// that version and since when, where the app that's open is an older one: it opens once a person
/// restarts the app, or closes it and opens it again. `said` is one sentence, where the app isn't as new as it
/// could be. `held` is why the version that waits still does though the app restarted for it. `back` is the version that was gone back from as it didn't open, and one sentence of that for the
/// person, shown until they close it; it's there until a newer one opened. `checked` is when
/// this computer last looked for a release; `busy`, that it looks or makes one ready now; `preparing`, that
/// it makes one ready (a box from before that says only `busy`). GET kuvo/box/app/events says it all again
/// as `update` changes.
pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let update = field(
        "update",
        serde_json::json!({"object": {
            "installed": "string",
            "waiting?": {"object": {"version": "string", "since": "number"}},
            "said?": "string",
            "held?": "string",
            "back?": {"object": {"version": "string", "words": "string"}},
            "checked?": "number",
            "busy": "bool",
            "preparing?": "bool",
        }}),
    )?;
    let mut found = 0;
    for route in answers.routes.iter_mut().filter(|route| route.route.contains(" kuvo/box/app")) {
        for shape in route.answers.values_mut() {
            found += super::remove_kuvo::add_beside(shape, "desktop", &update);
        }
    }
    if found == 4 { Ok(()) } else { Err("The exported app registration has changed".into()) }
}
