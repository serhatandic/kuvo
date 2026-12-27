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

/// What this computer had of its own as it joined, until the setup has it: in the link, so it's kept with
/// the join itself.
pub(crate) const BROUGHT: &str = "instructionsBrought";
/// What a main computer says that takes them, and where they're sent. (Not a change of the text: a main
/// from before would put it in the place of the setup's.)
pub(crate) const IMPORT: &str = kuvo_peers::setup_lists::SETUP_INSTRUCTIONS_IMPORT;

/// Keeps this computer's own text to bring along, before the link changes: the setup's takes the place of
/// the local copy then.
pub(crate) fn carry(files: &Files, link: &mut Link) -> Result<(), Error> {
    let own = match kept(link) {
        Some(text) => text,
        None => your_instructions::read_to_replace(files.root()).map_err(|_| Error::Installer(
            "Kuvo couldn’t read your instructions for every session on this computer. Try again in a moment.".into(),
        ))?,
    };
    let text = with(&own, link.extra.get(BROUGHT).and_then(Value::as_str).unwrap_or_default());
    if !text.is_empty() {
        link.extra.insert(BROUGHT.into(), json!(text));
    }
    Ok(())
}

fn paragraphs(text: &str) -> Vec<String> {
    let lines: Vec<_> = text.lines().map(str::trim_end).collect();
    lines.split(|line| line.is_empty()).filter(|lines| !lines.is_empty()).map(|lines| lines.join("\n")).collect()
}

/// The paragraphs of `more` that `text` doesn't have, in their order.
fn missing(text: &str, more: &str) -> String {
    let has = paragraphs(text);
    let whole = |text: &[String]| text.join("\n\n");
    let lines = |text: &[String]| format!("\n{}\n", whole(text));
    let more = paragraphs(more);
    // (Word for word: also where a paragraph of it is only some lines of one there.)
    if more.is_empty() || lines(&has).contains(&lines(&more)) {
        return String::new();
    }
    whole(&more.into_iter().filter(|each| !has.contains(each)).collect::<Vec<_>>())
}

/// `text`, with what it lacks of `more` below it. Never cut: past the most a person may write, all of it
/// stays, and the settings page asks for less at the next change.
fn with(text: &str, more: &str) -> String {
    let more = missing(text, more);
    match (text.trim(), more.as_str()) {
        (text, "") => text.to_owned(),
        ("", more) => more.to_owned(),
        (text, more) => format!("{text}\n\n{more}"),
    }
}

/// The most of it in one message, as JSON: a message is one frame, 64 KB.
const PIECE: usize = 48_000;

/// What goes in one message, and the rest: whole paragraphs, where one fits.
fn piece(text: &str) -> (&str, &str) {
    let mut bytes = 0;
    let Some((end, _)) = text.char_indices().find(|(_, letter)| {
        bytes += match letter {
            '"' | '\\' | '\n' | '\t' => 2,
            letter if letter.is_control() => 6,
            letter => letter.len_utf8(),
        };
        bytes > PIECE
    }) else {
        return (text, "");
    };
    let at = ["\n\n", "\n", " "].iter().find_map(|gap| text[..end].rfind(gap).filter(|at| *at > 0)).unwrap_or(end);
    (&text[..at], text[at..].trim_start_matches('\n'))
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

    /// Offers the setup what this computer had of its own as it joined. (Where the setup's text isn't
    /// here yet it's all of it: the main adds only what's missing.)
    pub(super) async fn offer_instructions(&mut self) -> Result<(), Error> {
        let Some(own) = self.link.extra.get(BROUGHT).and_then(Value::as_str).map(str::to_owned) else {
            return Ok(());
        };
        if self.forwarding.on_its_way(IMPORT) {
            return Ok(());
        }
        let Ok(setup) = self.link.setup() else { return Ok(()) };
        if setup.role == Role::Primary {
            if self.can_write().is_ok() {
                self.add_instructions(&own).await?;
                self.instructions_brought(false).await?;
            }
            return Ok(());
        }
        let main = setup.position.primary.clone();
        if !kuvo_wire::keys::decode_exact::<32>(&main).is_some_and(|key| self.knows_feature(&key, IMPORT)) {
            return Ok(());
        }
        let text = missing(&kept(&self.link).unwrap_or_default(), &own);
        if text.is_empty() {
            return self.instructions_brought(false).await;
        }
        let (now, more) = piece(&text);
        let request = ComputerRequest::ImportInstructions { text: now.to_owned(), more: !more.is_empty() };
        if !more.is_empty() && text != own {
            // (What goes on once this piece is there is told by the text it was cut from.)
            let mut next = self.link.clone();
            next.extra.insert(BROUGHT.into(), json!(text));
            self.commit(next).await?;
        }
        // (Its answer lets go of them: `receive_computer_answer`.)
        let (reply, answer) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = answer.await;
        });
        self.begin_computer_request(request, Submitter::Computer, reply).await
    }

    /// The setup has them, or the first piece where there's more.
    pub(super) async fn instructions_brought(&mut self, more: bool) -> Result<(), Error> {
        let mut next = self.link.clone();
        let brought = next.extra.shift_remove(BROUGHT);
        if let Some(text) = brought.as_ref().and_then(Value::as_str).filter(|_| more) {
            next.extra.insert(BROUGHT.into(), json!(piece(text).1));
        }
        self.commit(next).await
    }

    /// On the main computer: what `computer` had of its own as it joined, taken once
    /// (`more`: this isn't all of it yet).
    pub(super) async fn take_instructions(&mut self, computer: &str, at: u64, text: &str, more: bool) -> Result<Response, Error> {
        if changes::last(&self.link, computer, IMPORT) == 0 {
            self.changes.taking = (!more).then(|| changes::Taking { computer: computer.to_owned(), place: IMPORT.into(), at });
            let done = self.add_instructions(text).await;
            self.changes.taking = None;
            done?;
        }
        Ok(Response::ok(json!({})))
    }

    /// Below the setup's own, and saved with that they were taken.
    async fn add_instructions(&mut self, more: &str) -> Result<(), Error> {
        let had = kept(&self.link).unwrap_or_else(|| your_instructions::read(self.files.root()));
        let text = with(&had, more);
        if kept(&self.link).unwrap_or_default() == text {
            return self.commit(self.link.clone()).await;
        }
        self.save(SharedKind::SetupInstructions, json!(SetupInstructions { text }), None, None).await.map(drop)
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
    fn what_a_computer_brings_goes_below_and_only_what_is_missing() {
        assert_eq!(with("", "Use pnpm.\n"), "Use pnpm.");
        assert_eq!(with("Use pnpm.", "Write tests.\n\nBe brief."), "Use pnpm.\n\nWrite tests.\n\nBe brief.");
        let setup = "Use pnpm.\n\nWrite tests.\nAlways.\n\nBe brief.";
        assert_eq!(with(setup, setup), setup);
        assert_eq!(with(setup, "Write tests.  \r\nAlways.\r\n"), setup, "word for word but for the ends of its lines");
        assert_eq!(with(setup, "Always."), setup, "a line of a paragraph there");
        assert_eq!(with(setup, "Use p"), format!("{setup}\n\nUse p"), "never by a part of a line");
        // An older copy: what was changed or deleted since comes back once, the rest isn't there twice.
        assert_eq!(with(setup, "Use npm.\n\n\nBe brief.\n\nNo emoji."), format!("{setup}\n\nUse npm.\n\nNo emoji."));
        assert_eq!(missing(setup, ""), "");
        // Never cut, however long.
        let (long, more) = ("a".repeat(your_instructions::MOST), "b".repeat(your_instructions::MOST));
        assert_eq!(with(&long, &more), format!("{long}\n\n{more}"));
        // As many messages as it needs, each in one frame, and all of it there after the last.
        let long = ["漢".repeat(your_instructions::MOST), "\"\n".repeat(your_instructions::MOST), "Be brief.".into()].join("\n\n");
        let (mut rest, mut taken, mut messages) = (long.as_str(), String::new(), 0);
        while !rest.is_empty() {
            let (now, more) = piece(rest);
            assert!(!now.is_empty() && serde_json::to_vec(now).unwrap().len() <= PIECE + 2);
            (rest, taken, messages) = (more, with(&taken, now), messages + 1);
        }
        assert_eq!(messages, 4);
        assert_eq!(taken.matches('漢').count(), your_instructions::MOST);
        assert!(taken.ends_with("\n\nBe brief."));
    }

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
