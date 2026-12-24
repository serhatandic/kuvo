//! Rust-only contract of the chats a skill is written or changed in.
use super::{Answers, Route};
use serde_json::json;
use std::error::Error;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    // `draft` goes in the message box as it is. With `skill`, `session` is the chat its card
    // waits in; without, the app opens a new one.
    // `chat` is what that chat is called, until the list of sessions says it.
    answers.routes.push(serde_json::from_value::<Route>(json!({
        "route":"POST kuvo/marketplace/skill-chat","feature":"marketplace.skills.chat",
        "body":{"object":{"skill?":"string"}},
        "answers":{"200":{"object":{"draft":"string","session?":"string","title?":"string","chat?":"string"}}}
    }))?);
    Ok(())
}
