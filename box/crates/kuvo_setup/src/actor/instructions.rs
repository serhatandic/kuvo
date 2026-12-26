//! Your instructions for every session, kept for all the setup's computers the way the time zone
//! is, and changed from any of them as the analytics switch is: a member passes the change to the
//! main computer. Each computer keeps the setup's text in its own home as it reaches it
//! (`kuvo_store::your_instructions`), where every agent's turn reads it. Outside a setup, the
//! computer's own text is kept there alone.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{changes, Owner, Response, SetupHandle, computer_requests::ComputerRequest};
use crate::{Error, SharedKind, edits::Submitter, model::{Link, Role}, storage::Files};
use kuvo_store::your_instructions;

/// What the setup keeps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupInstructions {
    pub text: String,
}

/// What a computer whose release reads the setup's instructions says it answers.
pub const FEATURE: &str = kuvo_peers::setup_lists::SETUP_INSTRUCTIONS;

/// The setup's text as `link` keeps it (none: not in a setup, or not reached here yet).
pub(crate) fn kept(link: &Link) -> Option<String> {
    link.value(SharedKind::SetupInstructions)
        .and_then(|value| serde_json::from_value::<SetupInstructions>(value.clone()).ok())
        .map(|kept| kept.text)
}

/// Whether the setup has this text now.
pub(super) fn is_kept(link: &Link, text: &str) -> bool {
    kept(link).as_deref() == Some(text.trim())
}

/// Keeps the setup's text here, where it has one, for this computer's agents.
pub(crate) fn mirror(files: &Files, link: &Link) {
    if let Some(text) = kept(link)
        && let Err(error) = your_instructions::write(files.root(), &text)
    {
        eprintln!("keeping your instructions for every session: {error}");
    }
}

/// The text a change brings: trimmed at its ends, never longer than the most kept.
fn checked(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    if text.chars().count() > your_instructions::MOST {
        return Err("They're too long: keep them under 20,000 characters.");
    }
    Ok(text.to_owned())
}

/// The settings page: the one field, its revision the text it shows.
pub fn page(text: &str) -> Value {
    let mut page = kuvo_protocol::settings_pages::instructions::page(text);
    page["groups"][0]["rows"][0]["revision"] = json!(revision(text));
    page
}

/// A short revision for the text read, so one changed meanwhile is refused.
fn revision(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

impl SetupHandle {
    /// Your instructions for every session, as this computer has them now.
    pub fn instructions(&self) -> String {
        your_instructions::read(self.files.root())
    }

    /// The Instructions settings page.
    pub fn instructions_page(&self) -> Value {
        page(&self.instructions())
    }

    /// Adds `more` at their end, for all the setup's computers.
    pub async fn add_to_instructions(&self, more: &str) -> Result<(), kuvo_server::Refusal> {
        let now = your_instructions::read_for_change(self.files.root())
            .map_err(|error| kuvo_server::Refusal::new(http::StatusCode::SERVICE_UNAVAILABLE, format!("The saved instructions couldn't be read: {error}")))?;
        let text = if now.is_empty() { more.to_owned() } else { format!("{now}\n\n{more}") };
        self.change_instructions(&text, &revision(&now)).await.map(|_| ())
    }

    /// Changes them for all the setup's computers (this one's alone outside a setup), from the
    /// revision read (`was`): the page as it stands after, or why not.
    pub async fn change_instructions(&self, text: &str, was: &str) -> Result<Value, kuvo_server::Refusal> {
        use http::StatusCode;
        let now = your_instructions::read_for_change(self.files.root())
            .map_err(|error| kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, format!("The saved instructions couldn't be read: {error}")))?;
        if was != revision(&now) {
            return Err(kuvo_server::Refusal::json(StatusCode::CONFLICT, json!({"message": "It changed since you read it.", "page": self.instructions_page()})));
        }
        let text = checked(text).map_err(|why| kuvo_server::Refusal::new(StatusCode::BAD_REQUEST, why))?;
        if text == now {
            kuvo_store::files::seal_state(&self.files.root().join(your_instructions::FILE))
                .map_err(|error| kuvo_server::Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("They couldn't be kept: {error}")))?;
            return Ok(self.instructions_page());
        }
        let answer = self
            .request_command(super::Command::Instructions { text: text.clone() })
            .await
            .map_err(|error| kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
        if answer.status != 200 {
            let words = answer.value["message"].as_str().unwrap_or("Your main computer couldn't change them now.");
            return Err(kuvo_server::Refusal::new(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE), words));
        }
        // (Kept here at once, as the main computer kept them; its copy comes after anyway.)
        your_instructions::write(self.files.root(), &text).map_err(|error| kuvo_server::Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, format!("They couldn't be kept: {error}")))?;
        Ok(self.instructions_page())
    }
}

impl Owner {
    pub(super) async fn instructions(
        &mut self,
        text: String,
        seen: Option<u64>,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let answer = match self.link.setup().map(|setup| (setup.role, setup.position.primary.clone())) {
            Err(_) => Ok(Response::ok(json!({}))),
            Ok((Role::Primary, _)) => self.keep_instructions(text, seen).await,
            Ok((Role::Member, primary)) => {
                // (An older main computer not heard from yet turns down a change it can't read.)
                let main_is_older = kuvo_wire::keys::decode_exact::<32>(&primary)
                    .is_some_and(|key| self.lacks_feature(&key, FEATURE));
                if main_is_older {
                    Ok(Response {
                        status: 409,
                        value: json!({"message": "Your main computer needs a newer version of Kuvo to change your instructions from here. It updates by itself: try again once it has."}),
                    })
                } else {
                    let request = ComputerRequest::Instructions { text, seen };
                    if let Err(error) = self.begin_computer_request(request, Submitter::Computer, reply).await {
                        eprintln!("passing your instructions to the main computer: {error}");
                    }
                    return;
                }
            }
        };
        let _ = reply.send(answer);
    }

    /// On the main computer: the text kept for the setup (with `seen`, only in the place of that one).
    pub(super) async fn keep_instructions(&mut self, text: String, seen: Option<u64>) -> Result<Response, Error> {
        let text = checked(&text).map_err(Error::Invalid)?;
        if kept(&self.link).as_deref() != Some(text.as_str()) {
            if changes::since(&self.link, SharedKind::SetupInstructions, seen) {
                return Ok(changes::outrun());
            }
            self.save(SharedKind::SetupInstructions, json!(SetupInstructions { text }), None, None).await?;
        }
        Ok(Response::ok(json!({})))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_shows_the_text_and_a_revision_that_follows_it() {
        let page = page("Use pnpm.");
        let row = &page["groups"][0]["rows"][0];
        assert_eq!(row["value"], "Use pnpm.");
        assert_eq!(row["revision"], revision("Use pnpm."));
        assert_ne!(revision("Use pnpm."), revision("Use npm."));
    }

    #[test]
    fn a_text_too_long_is_turned_down_and_its_ends_are_trimmed() {
        assert_eq!(checked("  Use pnpm.\n").unwrap(), "Use pnpm.");
        assert!(checked(&"a".repeat(your_instructions::MOST + 1)).is_err());
    }

}
