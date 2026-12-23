//! New Skill and Change… go through a chat: the request is begun in its message box, and a skill
//! that's to change waits in it as it is now, on the card agents propose on. For one word the
//! person fixes it there and saves; for more they finish the sentence. No agent is started.
use super::own_skills::{Content, file_text};
use super::*;
use super::skill_proposals::KIND;
use crate::proposals::Asker;
use kuvo_server::{DispatchRequest, Dispatcher};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

const NEW: &str = "Write a skill for ";

/// COMPAT(2027-03-23): what the editor before this kept of a skill nobody saved
/// (`box/marketplace/skill-drafts-v1`). Goes when no beta with that editor is updated from.
#[derive(Deserialize)]
struct Kept {
    content: Content,
}

impl MarketplaceService {
    /// `{draft}` for a new skill, whose chat the app opens; with `skill`, also the `session` its
    /// card waits in, that `chat`'s title, and the skill's own `title`.
    pub(super) async fn skill_chat(&self, dispatcher: &Dispatcher, request: &DispatchRequest, body: &Value) -> (u16, Value) {
        let Some(skill) = opt(body, "skill") else {
            let draft = self.kept_draft("new").map_or_else(|| NEW.to_owned(), |kept| kept_request(&kept));
            self.hand_over("new");
            return (200, json!({ "draft": draft }));
        };
        let Some(proposals) = self.proposals.get() else {
            return no(503, "Kuvo is still starting on this computer. Try again in a moment.");
        };
        let key = format!("skill-{skill}");
        let kept = own_skills::valid_name(skill).then(|| self.kept_draft(&key)).flatten();
        let card = match self.skill_as_it_is(skill, kept.as_ref()) {
            Ok(card) => card,
            Err(words) => return no(409, &words),
        };
        let title = card.title.clone();
        let answer = |session: &str| (200, json!({
            "draft": format!("Change the skill {skill} so that "), "session": session, "title": title, "chat": format!("Change {title}"),
        }));
        // (Pressed again before anything came of it: the same chat, not one more.)
        if kept.is_none() && let Some(session) = proposals.quiet_about(KIND, &card.key) {
            return answer(&session);
        }
        let started = dispatcher.dispatch(DispatchRequest {
            method: http::Method::POST,
            path: "kuvo/sessions".into(),
            headers: request.headers.clone(),
            body: json!({ "chat": true, "title": format!("Change {title}") }).to_string().into(),
            caller: request.caller.clone(),
        }, CancellationToken::new()).await;
        let status = started.status.as_u16();
        let said: Value = match http_body_util::BodyExt::collect(started.body).await {
            Ok(body) => serde_json::from_slice(&body.to_bytes()).unwrap_or_default(),
            Err(error) => return no(502, &format!("Couldn’t open a chat: {error}")),
        };
        let Some(session) = opt(&said, "session").filter(|_| status == 200) else {
            return no(if status == 200 { 502 } else { status }, opt(&said, "message").unwrap_or("Couldn’t open a chat. Try again."));
        };
        let asker = Asker { session: session.into(), bot: None, name: None };
        if let Err(why) = proposals.propose(asker, card).await {
            return no(502, &why);
        }
        self.hand_over(&key);
        answer(session)
    }

    fn kept_draft(&self, key: &str) -> Option<Content> {
        let raw = kuvo_store::files::read(&self.kept_drafts().join(format!("{key}.json"))).ok().flatten()?;
        let kept: Kept = serde_json::from_slice(&raw).ok()?;
        let content = kept.content;
        let written = !content.instructions.trim().is_empty() || !content.description.trim().is_empty();
        written.then_some(content)
    }

    fn kept_drafts(&self) -> PathBuf {
        self.home.join("box/marketplace/skill-drafts-v1")
    }

    /// It's in a chat now, so it isn't handed over again. The file stays, under another name.
    fn hand_over(&self, key: &str) {
        let file = self.kept_drafts().join(format!("{key}.json"));
        if file.exists() && let Err(error) = std::fs::rename(&file, file.with_extension("json.handed")) {
            eprintln!("A skill's older draft couldn't be put aside: {error}");
        }
    }
}

/// An unsaved new skill as a request that gives all of its text back.
fn kept_request(kept: &Content) -> String {
    let mut said = String::from("Write a skill from what I began:\n");
    for (title, text) in [("Name", kept.name.trim()), ("Used when", kept.description.trim())] {
        if !text.is_empty() { said.push_str(&format!("\n{title}: {text}")); }
    }
    if !kept.instructions.trim().is_empty() { said.push_str(&format!("\n\n{}\n", kept.instructions.trim_end())); }
    for file in &kept.files {
        if let Some(text) = file_text(file) { said.push_str(&format!("\n{}:\n\n{}\n", file.path, text.trim_end())); }
    }
    said
}
