//! The setup's accepted plan notices. A local receipt is never a substitute for the shared view.
use super::{Act, Block, BoxClient, Context, Control, Duration, Push, Reading, Row, SettingsView, Side, Tone, said};
use crate::yours::Show;
use kuvo_box::areas::Computer;
use kuvo_box::transport::Request;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const EDITS: &str = "kuvo/data/edits";
const KIND: &str = "setupUsageNotices";
const KINDS: [(&str, &str, &str, &str); 3] = [
    ("underTenPercent", "row-notify-plan-almost-out", "A plan is almost out", "Under 10% left."),
    ("healthyToClose", "row-notify-plan-close", "A plan is cutting it close", "On pace to end with little left."),
    ("closeToRunningOut", "row-notify-plan-runs-out", "A plan will run out before it resets", "At the pace you’re using it."),
];

#[derive(Deserialize)]
struct View {
    revision: String,
    fields: HashMap<String, Show>,
    choices: Vec<Choice>,
    owner: String,
    stale: bool,
}

#[derive(Deserialize)]
struct Choice {
    field: String,
    id: String,
    proposed: Show,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    field: &'static str,
    show: Show,
    resolution: Option<(String, &'static str)>,
    revision: String,
}

#[derive(Default)]
pub(super) struct Notices {
    view: Option<kuvo_box::Result<View>>,
    saving: bool,
    pending: HashMap<String, Edit>,
    other_pending: bool,
    warning: Option<String>,
}

#[derive(Deserialize)]
struct Receipt {
    operation: String,
    status: Status,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Status {
    Pending,
    Committed,
    Choice,
    #[serde(other)]
    Other,
}

// The outbox also covers a change made before Settings (or the app) was closed.
// Read it before the view so a settled edit is followed by a fresh read.
fn read(client: &BoxClient) -> kuvo_box::Result<(View, Vec<Receipt>)> {
    #[derive(Deserialize)]
    struct Outbox {
        entries: Vec<Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        r#ref: Value,
        receipt: Receipt,
    }
    let outbox: Outbox = client.get("kuvo/data/edits/outbox")?;
    let receipts = outbox.entries.into_iter().filter(|entry| entry.r#ref["kind"] == KIND).map(|entry| entry.receipt).collect();
    let view = client.get(&format!("{EDITS}?kind={KIND}"))?;
    Ok((view, receipts))
}

impl SettingsView {
    pub(super) fn read_plan_notices(&mut self, opening: bool, cx: &mut Context<Self>) {
        if self.plan_notices.saving {
            return;
        }
        self.tasks.remove("plan-again");
        if opening {
            self.plan_notices.view = None;
            self.plan_notices.warning = None;
        }
        self.run_on(
            self.home.clone(),
            "plan-read",
            read,
            |this, read, cx| {
                let notices = &mut this.plan_notices;
                match read {
                    Ok((view, receipts)) => {
                        notices.other_pending = false;
                        for receipt in &receipts {
                            if receipt.status == Status::Pending {
                                notices.other_pending |= !notices.pending.contains_key(&receipt.operation);
                            } else if notices.pending.contains_key(&receipt.operation) {
                                notices.warning = Some("The main computer couldn’t accept your change. Choose again.".into());
                            }
                        }
                        notices.pending.retain(|id, _| receipts.iter().any(|r| r.operation == *id && r.status == Status::Pending));
                        notices.view = Some(Ok(view));
                    }
                    Err(error) => notices.view = Some(Err(error)),
                }
                this.follow_plan_notices(cx);
            },
            cx,
        );
    }

    fn follow_plan_notices(&mut self, cx: &mut Context<Self>) {
        let notices = &self.plan_notices;
        if notices.pending.is_empty() && !notices.other_pending && !matches!(&notices.view, Some(Ok(view)) if view.stale) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.visible && this.side == Side::Yours && this.yours == "notifications" {
                    this.read_plan_notices(false, cx);
                }
            })
            .ok();
        });
        self.tasks.insert("plan-again".into(), task);
    }

    pub(super) fn change_plan_notice(&mut self, edit: Edit, cx: &mut Context<Self>) {
        let notices = &mut self.plan_notices;
        if notices.saving
            || notices.other_pending
            || notices.pending.values().any(|pending| pending.field == edit.field)
            || !matches!(&notices.view, Some(Ok(view)) if view.revision == edit.revision)
        {
            return;
        }
        self.tasks.remove("plan-read");
        self.tasks.remove("plan-again");
        notices.saving = true;
        notices.warning = None;
        let mut body = json!({"ref":{"kind":KIND},"operation":BoxClient::new_id(),"baseRevision":edit.revision});
        if let Some((id, side)) = &edit.resolution {
            body["resolve"] = json!({"id":id,"use":side});
        } else {
            body["fields"] = json!({(edit.field):edit.show});
        }
        self.run_on(
            self.home.clone(),
            "plan-save",
            move |client| client.value::<Receipt>(&Request::post(EDITS, body)),
            move |this, answer, cx| {
                let notices = &mut this.plan_notices;
                notices.saving = false;
                match answer {
                    Ok(receipt) if receipt.status == Status::Pending => {
                        notices.pending.insert(receipt.operation, edit);
                        this.follow_plan_notices(cx);
                        return;
                    }
                    Ok(receipt) if matches!(receipt.status, Status::Committed | Status::Choice) => {}
                    Err(error) if error.refusal().is_some_and(|r| r.status == 409) => {
                        notices.warning = Some("Plan notices changed. Check the current choices and try again.".into());
                    }
                    Err(error) => notices.warning = Some(format!("Couldn’t confirm your change. {}", said(&error))),
                    _ => notices.warning = Some("Couldn’t confirm your change. Check the current choices.".into()),
                }
                notices.view = None;
                this.read_plan_notices(false, cx);
            },
            cx,
        );
    }
}

impl Notices {
    pub(super) fn extend(&self, rows: &mut Vec<Row>, computers: &Reading<Vec<Computer>>) -> Option<Block> {
        let note = |words: String, warning| Block::Note { key: "note-plan-notices".into(), words, warning, busy: false };
        let view = match &self.view {
            Some(Ok(view)) => Some(view),
            Some(Err(error))
                if error.refusal().is_some_and(|r| matches!(r.status, 400 | 404)) || matches!(error, kuvo_box::Error::NeedsUpdating { .. }) =>
            {
                None
            }
            error => {
                for (_, key, title, detail) in KINDS {
                    rows.push(Row::new(key, title, detail, if error.is_none() { Control::Busy("Reading…".into()) } else { Control::None }));
                }
                return error
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
                    .map(|error| note(format!("Couldn’t read plan notices. {}", said(error)), true));
            }
        };
        let owner = match (view, computers) {
            (Some(view), Reading::Ready(list)) => list.iter().find(|computer| computer.key == view.owner),
            _ => None,
        };
        // Only a peer's complete announcement lists the shared-notices capability.
        let older = view.is_none()
            || owner.is_some_and(|c| !c.here && c.features.as_ref().is_some_and(|features| !features.iter().any(|f| f == "usage.shared-notices")));
        let main = owner.map_or("the main computer", |c| c.name.as_str());
        for (field, key, title, detail) in KINDS {
            let picked = view.and_then(|v| v.fields.get(field)).copied();
            let shown = if view.is_none() { "Unavailable" } else { picked.map_or("Each computer’s own", Show::title) };
            let mut row = Row::new(key, title, detail, Control::Text(shown.into()));
            if let Some(view) = view.filter(|_| !older) {
                let act = |show, resolution| Act::PlanNotice(Edit { field, show, resolution, revision: view.revision.clone() });
                let pending = self.pending.values().find(|edit| edit.field == field);
                let can = !self.saving && !self.other_pending && pending.is_none();
                if let Some(edit) = pending {
                    row.notice = Some((format!("Saved here. Waiting for {main} to accept {}.", edit.show.title()), Tone::Quiet));
                }
                if let Some(choice) = view.choices.iter().find(|c| c.field == field)
                    && can
                    && let Some(accepted) = picked
                {
                    row.control = Control::Buttons(vec![
                        Push::new(format!("Keep {shown}"), act(accepted, Some((choice.id.clone(), "accepted")))),
                        Push::new(format!("Use {}", choice.proposed.title()), act(choice.proposed, Some((choice.id.clone(), "proposed")))),
                    ]);
                    row.notice = Some((format!("Another computer chose {shown} while your change was waiting."), Tone::Warning));
                } else {
                    row.control = Control::Menu {
                        shown: Some(shown.into()),
                        choices: Show::ALL
                            .into_iter()
                            .map(|show| (show.title().into(), None, None, can.then(|| act(show, None)), Some(show) == picked))
                            .collect(),
                    };
                }
            }
            rows.push(row);
        }
        if view.is_none() {
            Some(note("Sharing plan notices requires a newer version of Kuvo.".into(), true))
        } else if older {
            Some(note(format!("Sharing plan notices requires a newer version of Kuvo on {main}."), true))
        } else if let Some(warning) = &self.warning {
            Some(note(warning.clone(), true))
        } else if self.other_pending {
            Some(note(format!("Saved here. Waiting for {main} to accept a plan notice change."), false))
        } else if self.pending.is_empty() && view.is_some_and(|v| v.stale) {
            Some(note(format!("Showing the last plan notices received from {main}."), false))
        } else {
            None
        }
    }
}
