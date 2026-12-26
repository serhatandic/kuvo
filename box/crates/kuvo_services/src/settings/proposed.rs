//! A setting an agent asks to change, on the shared card (`crate::proposals`): what it was and
//! would be, in the words its own page asks with, and carried out as the page's control does it
//! once the person says yes, as their own request.
use super::{by_agents::*, from_others::There, *};
use crate::proposals::{Answer, Change, Done, Draft, Later, ProposalKind, Proposals, Style, View};
use kuvo_protocol::settings_pages::marks::Mark;

pub(super) const KIND: &str = "setting";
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
            title: self.card_title(),
            declined: format!("You left {} as it was.", self.title),
            declined_words: "Not changed".into(),
            quiet: false,
            // (Shown and kept: nothing that looks like a key.)
            reason: reason.map(|reason| kuvo_agents::redact_credentials(&reason)),
            payload: json!(self),
        }
    }

    pub(super) fn card_title(&self) -> String {
        self.asked.clone().unwrap_or_else(|| match (&self.action, self.title.rsplit_once(" › ")) {
            (None, Some((place, _))) => place.to_owned(),
            _ => self.title.trim_end_matches('…').to_owned(),
        })
    }

    pub(super) fn read(payload: &Value) -> Result<Self, String> {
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
    async fn control(&self, ctx: &Context, wanted: &Wanted, other: bool) -> Result<Option<Control>, String> {
        let Ok(section) = Section::parse(&wanted.section) else { return Ok(None) };
        // (Never by this way either, whatever was kept.)
        if let Mark::Never(why) = judged(Seen { section, other }, &wanted.row, wanted.action.as_deref(), None) {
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

    pub(super) async fn shown(&self, wanted: &Wanted, other: bool) -> Result<View, String> {
        let ctx = self.context(None)?;
        let here = pages::computer_title(&ctx).await;
        let Some(Control { section, row, action, .. }) = self.control(&ctx, wanted, other).await? else {
            let section = Section::parse(&wanted.section).ok();
            return Ok(View { stale: Some(section.map_or(GONE, gone).into()), ..View::default() });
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
                view.stale = Some(not_now(why));
                view.line = Some(format!("On {where_}"));
            }
            None => view.verb = Some(action["confirm"]["button"].as_str().or(action["form"]["submit"].as_str()).unwrap_or(title).into()),
        }
        // (What its page asks says what it's about, and often how many and where.)
        if let Some(asks) = what_it_asks(&action).filter(|_| view.stale.is_none()) {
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

    /// `person`: their own request, where they said yes on this computer.
    pub(super) async fn carried_out(&self, wanted: &Wanted, base: &str, person: Option<DispatchRequest>, other: bool) -> Result<Done, Refusal> {
        let unread = |why: String| refused(StatusCode::SERVICE_UNAVAILABLE, why);
        let ctx = self.context(person).map_err(unread)?;
        let Some(Control { section, page, row, action }) = self.control(&ctx, wanted, other).await.map_err(unread)? else {
            return Err(refused(StatusCode::CONFLICT, GONE));
        };
        let mut body = json!({"was": base, "confirmed": true});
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
                return Ok(Done { told: format!("{line} {words} settings_read says later how it is."), words, line, ..Done::default() });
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
            return Ok(Done { words: "Changed.".into(), line, told, ..Done::default() });
        }
        let line = format!("You said yes to {}.", title.trim_end_matches('…'));
        Ok(Done { told: format!("{line} It's done, or under way where it takes a while: settings_read says how it is now."), words: "Done, or under way.".into(), line, ..Done::default() })
    }
}

/// Why a control that's gone from its page can't be used: Storage lists only what there is to clear,
/// and a page still measuring may not list it yet.
fn gone(section: Section) -> &'static str {
    match section {
        Section::Storage => "Storage doesn’t offer this now. There may be nothing left to clear.",
        _ => GONE,
    }
}

fn not_now(why: &str) -> String {
    format!("This can’t be done now. {why}")
}

fn style(field: &Value, values: [&Value; 2]) -> Style {
    let long = |text: &str| text.contains('\n') || text.chars().count() > 80;
    if field["kind"] != "choice" && values.iter().any(|value| value.as_str().is_some_and(long)) { Style::Text } else { Style::Line }
}

impl ProposalKind for AgentSettings {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(async move {
            match There::of(payload) {
                Some(there) => self.shown_there(there?),
                None => self.shown(&Wanted::read(payload)?, false).await,
            }
        })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            let unread = |why: String| refused(StatusCode::SERVICE_UNAVAILABLE, why);
            match There::of(payload) {
                Some(there) => self.carried_out_there(there.map_err(unread)?, answer).await,
                None => self.carried_out(&Wanted::read(payload).map_err(unread)?, &answer.base, Some(answer.request), false).await,
            }
        })
    }

    fn undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move { self.taken_back(payload).await.map(|(done, _)| done) })
    }

    fn with_message<'a>(&'a self, payload: &'a Value, back: bool, _left: Option<&'a Value>) -> Later<'a, Result<Option<Value>, Refusal>> {
        Box::pin(async move {
            let mut wanted = payload.clone();
            if !back {
                wanted["back"]["before"] = payload["back"]["set"].clone();
                wanted["back"]["set"] = payload["back"]["before"].clone();
            }
            self.taken_back(&wanted).await.map(|(_, changed)| changed.then_some(Value::Null))
        })
    }
}
