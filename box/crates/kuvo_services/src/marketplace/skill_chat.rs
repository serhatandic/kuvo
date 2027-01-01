//! New Skill and Change… go through a chat: the request is begun in its message box, and a skill
//! that's to change waits in it as it is now, on the card agents propose on. For one word the
//! person fixes it there and saves; for more they finish the sentence. No agent is started.
use super::*;
use super::skill_proposals::KIND;
use crate::proposals::Asker;
use kuvo_server::{DispatchRequest, Dispatcher};
use tokio_util::sync::CancellationToken;

const NEW: &str = "Write a skill for ";

impl MarketplaceService {
    /// `{draft}` for a new skill, whose chat the app opens; with `skill`, also the `session` its
    /// card waits in, that `chat`'s title, and the skill's own `title`.
    pub(super) async fn skill_chat(&self, dispatcher: &Dispatcher, request: &DispatchRequest, body: &Value) -> (u16, Value) {
        let Some(skill) = opt(body, "skill") else {
            return (200, json!({ "draft": NEW }));
        };
        let Some(proposals) = self.proposals.get() else {
            return no(503, "Kuvo is still starting on this computer. Try again in a moment.");
        };
        let card = match self.skill_as_it_is(skill) {
            Ok(card) => card,
            Err(words) => return no(409, &words),
        };
        let title = card.title.clone();
        let answer = |session: &str| (200, json!({
            "draft": format!("Change the skill {skill} so that "), "session": session, "title": title, "chat": format!("Change {title}"),
        }));
        // (Pressed again before anything came of it: the same chat, not one more.)
        if let Some(session) = proposals.quiet_about(KIND, &card.key) {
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
        let asker = Asker { session: session.into(), child: None, bot: None, name: None };
        if let Err(why) = proposals.propose(asker, card).await {
            return no(502, &why);
        }
        answer(session)
    }
}
