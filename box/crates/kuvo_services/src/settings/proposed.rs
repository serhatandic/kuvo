//! A setting an agent asks to change, on the shared card (`crate::proposals`): what it was and
//! would be, in the words its own page asks with, and carried out as the page's control does it
//! once the person says yes, as their own request.
use super::{by_agents::*, *};
use crate::proposals::{Answer, Change, Done, Draft, Later, ProposalKind, Proposals, Style, View};
use kuvo_protocol::settings_pages::marks::Mark;

const KIND: &str = "setting";
const GONE: &str = "That isn’t in Settings any more.";
const SO_ALREADY: &str = "It’s already set that way.";

/// The control a kept wish is about, as its page has it now.
struct Control {
    section: Section,
    page: Value,
    row: Value,
    action: Option<Value>,
}

impl Wanted {
    pub fn draft(self, reason: Option<String>) -> Draft {
        Draft {
            kind: KIND,
            key: self.key(),
            // (A new value's card names the setting beside what it was and would be: only where
            // it is stands above.)
            title: self.asked.clone().unwrap_or_else(|| match (&self.action, self.title.rsplit_once(" › ")) {
                (None, Some((place, _))) => place.to_owned(),
                _ => self.title.trim_end_matches('…').to_owned(),
            }),
            declined: format!("You left {} as it was.", self.title),
            declined_words: "Not changed".into(),
            quiet: false,
            // (Shown and kept: nothing that looks like a key.)
            reason: reason.map(|reason| kuvo_agents::redact_credentials(&reason)),
            payload: json!(self),
        }
    }

    fn read(payload: &Value) -> Result<Self, String> {
        serde_json::from_value(payload.clone()).map_err(|_| GONE.to_owned())
    }
}

impl AgentSettings {
    /// Its cards are this one's to word and carry out.
    pub fn register(&self, proposals: &Proposals) {
        proposals.register(KIND, Arc::new(self.clone()));
        // (An open card says how the setting is now, so it's read again after any change here.)
        let (proposals, mut changed) = (proposals.clone(), self.settings.changed.subscribe());
        tokio::spawn(async move {
            while changed.changed().await.is_ok() {
                proposals.changed();
            }
        });
    }

    /// None: the row, or its action, isn't there now.
    async fn control(&self, ctx: &Context, wanted: &Wanted) -> Result<Option<Control>, String> {
        let Ok(section) = Section::parse(&wanted.section) else { return Ok(None) };
        // (Never by this way either, whatever was kept.)
        if let Mark::Never(why) = judged(section, &wanted.row, wanted.action.as_deref(), None) {
            return Err(why.into());
        }
        let page = ctx.read(section).await;
        let Some(row) = find_row(&page, &wanted.row).cloned() else {
            // (A page that couldn't be read says so in its notes; its rows aren't gone.)
            return match page["groups"].as_array().is_none_or(Vec::is_empty).then(|| page["notes"][0]["words"].as_str()).flatten() {
                Some(why) => Err(why.into()),
                None => Ok(None),
            };
        };
        let action = match &wanted.action {
            None => None,
            Some(id) => match find_action(&row, id) {
                Some(action) => Some(action.clone()),
                None => return Ok(None),
            },
        };
        Ok(Some(Control { section, page, row, action }))
    }

    async fn shown(&self, payload: &Value) -> Result<View, String> {
        let wanted = Wanted::read(payload)?;
        let ctx = self.context(None)?;
        let here = pages::computer_title(&ctx).await;
        let Some(Control { section, row, action, .. }) = self.control(&ctx, &wanted).await? else {
            return Ok(View { stale: Some(GONE.into()), ..View::default() });
        };
        let where_ = owner_of(&row).unwrap_or(&here);
        let base = kit::revision(&row, action.as_ref()).as_str().unwrap_or_default().to_owned();
        let mut view = View { base, line: Some(format!("Setting on {where_}")), ..View::default() };
        let Some(action) = action else {
            view.changes = vec![Change {
                key: "value".into(),
                title: row["title"].as_str().filter(|title| !title.is_empty()).unwrap_or(title_of(section)).into(),
                style: style(&row, [&row["value"], &wanted.value]),
                was: person_words(&row, &row["value"]),
                now: person_words(&row, &wanted.value),
                ..Change::default()
            }];
            if row["value"] == wanted.value {
                view.stale = Some(SO_ALREADY.into());
            } else if let Some(why) = why_not(&row) {
                view.stale = Some(not_now(why));
            } else {
                view.verb = Some("Change".into());
            }
            let below = &row["confirmBelow"];
            if wanted.value.as_f64().zip(below["value"].as_f64()).is_some_and(|(value, limit)| value < limit) {
                view.warning = below["confirm"]["body"].as_str().map(str::to_owned);
                view.destructive = true;
            }
            view.notice = Some(format!("Change {}?", wanted.title));
            return Ok(view);
        };
        let title = action["title"].as_str().unwrap_or_default().trim_end_matches('…');
        view.destructive = action["style"] == "destructive";
        view.warning = action["confirm"]["body"].as_str().filter(|body| !body.is_empty()).map(str::to_owned);
        match why_not(&action).or_else(|| action["id"].as_str().and_then(|id| kit::why_not_its_menu(&row, id))) {
            Some(why) => {
                view.stale = Some(none_left(&wanted, why).map_or_else(|| not_now(why), str::to_owned));
                view.line = Some(format!("On {where_}"));
            }
            None => view.verb = Some(action["confirm"]["button"].as_str().or(action["form"]["submit"].as_str()).unwrap_or(title).into()),
        }
        // (What its page asks says what it's about, and often how many and where.)
        if let Some(asks) = action["confirm"]["title"].as_str().filter(|asks| !asks.is_empty() && view.stale.is_none()) {
            // (Its own title may have a computer's name in it, which says nothing of where it is.)
            view.asks = Some((asks.to_owned(), format!("On {where_}")));
            let around = asks.replace(row["title"].as_str().filter(|title| !title.is_empty()).unwrap_or("\0"), "");
            view.line = Some(if around.contains(where_) { asks.to_owned() } else { format!("{asks} · {where_}") });
        }
        let fields = action["form"]["fields"].as_array().map(Vec::as_slice).unwrap_or_default();
        for (id, value) in wanted.values.as_object().into_iter().flatten() {
            let Some(field) = fields.iter().find(|field| field["id"] == *id) else { continue };
            let was = &field["value"];
            // (What a server's command or address was can hold a key: only what it would be is said.)
            let said = !(guarded(section) && was.as_str().is_some_and(|was| !was.is_empty()));
            view.changes.push(Change {
                key: id.clone(),
                title: field["title"].as_str().unwrap_or(id).into(),
                style: style(field, [was, value]),
                was: if said { person_words(field, was).filter(|_| was.as_str() != Some("")) } else { None },
                now: person_words(field, value),
                ..Change::default()
            });
        }
        Ok(view)
    }

    async fn carried_out(&self, payload: &Value, answer: Answer) -> Result<Done, Refusal> {
        let unread = |why: String| refused(StatusCode::SERVICE_UNAVAILABLE, why);
        let wanted = Wanted::read(payload).map_err(unread)?;
        let ctx = self.context(Some(answer.request)).map_err(unread)?;
        let Some(Control { section, page, row, action }) = self.control(&ctx, &wanted).await.map_err(unread)? else {
            return Err(refused(StatusCode::CONFLICT, GONE));
        };
        let mut body = json!({"was": answer.base, "confirmed": true});
        match &action {
            None => body["value"] = wanted.value.clone(),
            Some(action) => if let Some(fields) = action["form"]["fields"].as_array() {
                body["values"] = filled(fields, &wanted.values).map_err(bad)?;
            },
        }
        let title = heading(section, &page, &row, action.as_ref());
        let after = match mutate(ctx, section, wanted.row.clone(), wanted.action.clone(), body).await {
            Ok(after) => after,
            // (It's on its way: the card is answered, so nobody is told later that it was left as it was.)
            Err(refusal) => {
                let words = sent(refusal).await?;
                let line = format!("You said yes to {}.", title.trim_end_matches('…'));
                return Ok(Done { told: format!("{line} {words} settings_read says later how it is."), words, title: None, open: None, line });
            }
        };
        if action.is_none() {
            let words = |row: &Value| person_words(row, &row["value"]).unwrap_or_else(|| "not set".into());
            let after = find_row(&after, &wanted.row);
            // (A long text is named, not said again in the chat.)
            let line = match after.map(&words).filter(|now| now.chars().count() <= 60 && !now.contains('\n')) {
                Some(now) => format!("You changed {title} to {now}."),
                None => format!("You changed {title}."),
            };
            let told = match after {
                Some(after) => format!("{line} It was {}, and is now {}.", words(&row), words(after)),
                None => line.clone(),
            };
            return Ok(Done { words: "Changed.".into(), title: None, open: None, line, told });
        }
        let line = format!("You said yes to {}.", title.trim_end_matches('…'));
        Ok(Done { told: format!("{line} It's done, or under way where it takes a while: settings_read says how it is now."), words: "Done, or under way.".into(), title: None, open: None, line })
    }
}

/// Why an action that ran out of what it was about can't be done: what happened, in a sentence.
/// (Its page's own note is a word or two, for its button. Any other reason is said as it is.)
fn none_left(wanted: &Wanted, why: &str) -> Option<&'static str> {
    if !matches!(why, "None now." | "None kept.") {
        return None;
    }
    Some(match (wanted.row.as_str(), wanted.action.as_deref()?) {
        ("archived-sessions", "delete-archived") => "There are no archived sessions left to delete.",
        ("worktrees-safe", "remove-safe") => "There are no worktrees left that are safe to remove.",
        ("unused-worktrees", "remove-unused") => "There are no unused worktrees left to remove.",
        ("older-copies", "clear") => "There are no older versions left to clear.",
        ("logs", "delete") => "There are no logs left to delete.",
        _ => return None,
    })
}

fn not_now(why: &str) -> String {
    format!("This can’t be done now. {why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every action whose page only notes "None now." says on its card what there's none of, and
    /// one that's stopped by anything else keeps its own reason.
    #[test]
    fn an_action_with_nothing_left_says_what_ran_out() {
        let wanted = |row: &str, action: &str| Wanted {
            section: "storage".into(), row: row.into(), action: Some(action.into()),
            value: Value::Null, values: Value::Null, title: String::new(), asked: None,
        };
        for (row, action, note) in [
            ("archived-sessions", "delete-archived", "None now."), ("worktrees-safe", "remove-safe", "None now."),
            ("unused-worktrees", "remove-unused", "None now."), ("logs", "delete", "None now."), ("older-copies", "clear", "None kept."),
        ] {
            let said = none_left(&wanted(row, action), note).unwrap_or_else(|| panic!("{row} only says {note}"));
            assert!(said.starts_with("There are no ") && said.contains(" left"), "{said}");
        }
        assert_eq!(none_left(&wanted("unused-worktrees", "remove-unused"), "The coding agents aren't ready."), None);
    }
}

fn style(field: &Value, values: [&Value; 2]) -> Style {
    let long = |text: &str| text.contains('\n') || text.chars().count() > 80;
    if field["kind"] != "choice" && values.iter().any(|value| value.as_str().is_some_and(long)) { Style::Text } else { Style::Line }
}

impl ProposalKind for AgentSettings {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(self.shown(payload))
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(self.carried_out(payload, answer))
    }
}
