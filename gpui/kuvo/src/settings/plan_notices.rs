//! The setup's accepted plan notices. A local receipt is never a substitute for the shared view.
use super::{Act, BoxClient, Context, Control, Duration, Push, Reading, Row, SettingsView, Side, Tone, said};
use crate::yours::Notify;
use kuvo_box::areas::Computer;
use kuvo_box::transport::Request;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const EDITS: &str = "kuvo/data/edits";
const KIND: &str = "setupUsageNotices";
const FIELD: &str = "underTenPercent";
const KEY: &str = "row-notify-plan-almost-out";

#[derive(Deserialize)]
struct View {
    revision: String,
    fields: HashMap<String, Notify>,
    choices: Vec<Choice>,
    owner: String,
    stale: bool,
    /// Where nobody chose since: the switch your computers shared before.
    #[serde(skip)]
    before: bool,
}

impl View {
    fn on(&self) -> bool {
        self.fields.get(FIELD).map_or(self.before, |notify| notify.on())
    }
}

#[derive(Deserialize)]
struct Choice {
    field: String,
    id: String,
    proposed: Notify,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    on: Notify,
    resolution: Option<(String, &'static str)>,
    revision: String,
}

#[derive(Default)]
pub(super) struct Notices {
    view: Option<kuvo_box::Result<View>>,
    saving: Option<Edit>,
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
    let mut view: View = client.get(&format!("{EDITS}?kind={KIND}"))?;
    if !view.fields.contains_key(FIELD) {
        view.before = client.usage_settings()?.notices.under_ten_percent;
    }
    Ok((view, receipts))
}

impl SettingsView {
    pub(super) fn read_plan_notices(&mut self, opening: bool, cx: &mut Context<Self>) {
        if self.plan_notices.saving.is_some() {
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
                                notices.warning = Some("Your main computer couldn’t accept your change. Try again.".into());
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
        if notices.saving.is_some()
            || notices.other_pending
            || !notices.pending.is_empty()
            || !matches!(&notices.view, Some(Ok(view)) if view.revision == edit.revision)
        {
            return;
        }
        self.tasks.remove("plan-read");
        self.tasks.remove("plan-again");
        notices.saving = Some(edit.clone());
        notices.warning = None;
        let mut body = json!({"ref":{"kind":KIND},"operation":BoxClient::new_id(),"baseRevision":edit.revision});
        if let Some((id, side)) = &edit.resolution {
            body["resolve"] = json!({"id":id,"use":side});
        } else {
            body["fields"] = json!({(FIELD):edit.on});
        }
        self.run_on(
            self.home.clone(),
            "plan-save",
            move |client| client.value::<Receipt>(&Request::post(EDITS, body)),
            move |this, answer, cx| {
                let notices = &mut this.plan_notices;
                notices.saving = None;
                match answer {
                    Ok(receipt) if receipt.status == Status::Pending => {
                        notices.pending.insert(receipt.operation, edit);
                        this.follow_plan_notices(cx);
                        return;
                    }
                    Ok(receipt) if matches!(receipt.status, Status::Committed | Status::Choice) => {}
                    Err(error) if error.refusal().is_some_and(|r| r.status == 409) => {
                        notices.warning = Some("This changed on another computer meanwhile. Check it and try again.".into());
                    }
                    Err(error) => notices.warning = Some(format!("Couldn’t confirm your change. {}", said(&error))),
                    _ => notices.warning = Some("Couldn’t confirm your change. Check it and try again.".into()),
                }
                notices.view = None;
                this.read_plan_notices(false, cx);
            },
            cx,
        );
    }
}

impl Notices {
    /// Its row: a switch, on or off for all your computers. While a change of yours is on its way
    /// it stands as you set it, and says whom it waits for.
    pub(super) fn row(&self, computers: &Reading<Vec<Computer>>) -> Row {
        let row = |control| Row::new(KEY, "A plan is almost used up", "", control);
        let view = match &self.view {
            None => return row(Control::Thing { buttons: Vec::new(), menu: Vec::new(), switch: None, busy: Some("Reading…".into()) }),
            Some(Ok(view)) => view,
            Some(Err(error)) => {
                let mut row = row(Control::None);
                if error.refusal().is_some_and(|refusal| matches!(refusal.status, 400 | 404)) || matches!(error, kuvo_box::Error::NeedsUpdating { .. }) {
                    row.detail = "Your main computer needs a newer Kuvo first.".into();
                } else {
                    row.notice = Some((format!("Couldn’t read this. {}", said(error)), Tone::Warning));
                }
                return row;
            }
        };
        let owner = match computers {
            Reading::Ready(list) => list.iter().find(|computer| computer.key == view.owner),
            _ => None,
        };
        let main = owner.map_or("your main computer", |computer| computer.name.as_str());
        let accepted = view.on();
        // Only a peer's complete announcement lists the shared-notices capability.
        if owner.is_some_and(|c| !c.here && c.features.as_ref().is_some_and(|features| !features.iter().any(|f| f == "usage.shared-notices"))) {
            let mut row = row(Control::Switch { on: accepted, act: None });
            row.detail = format!("{main} needs a newer Kuvo first.");
            return row;
        }
        let act = |on, resolution| Act::PlanNotice(Edit { on, resolution, revision: view.revision.clone() });
        let going = |on, words: String| row(Control::Thing { buttons: Vec::new(), menu: Vec::new(), switch: Some((on, None)), busy: Some(words) });
        if let Some(edit) = &self.saving {
            return going(edit.on.on(), "Saving…".into());
        }
        if let Some(edit) = self.pending.values().next() {
            return going(edit.on.on(), format!("Waiting for {main}"));
        }
        if self.other_pending {
            return going(accepted, format!("Waiting for {main}"));
        }
        let choice = view.choices.iter().find(|choice| choice.field == FIELD && choice.proposed.on() != accepted);
        let mut row = row(match choice {
            Some(choice) => Control::Buttons(vec![
                Push::new(if accepted { "Keep On" } else { "Keep Off" }, act(Notify::when(accepted), Some((choice.id.clone(), "accepted")))),
                Push::new(if accepted { "Turn Off" } else { "Turn On" }, act(choice.proposed, Some((choice.id.clone(), "proposed")))),
            ]),
            None => Control::Switch { on: accepted, act: Some(act(Notify::when(!accepted), None)) },
        });
        if view.stale {
            row.detail = format!("As last heard from {main}.");
        }
        row.notice = match (&self.warning, choice) {
            (Some(warning), _) => Some((warning.clone(), Tone::Warning)),
            (None, Some(_)) => Some((format!("Another computer turned this {} while your change was waiting.", if accepted { "on" } else { "off" }), Tone::Warning)),
            (None, None) => None,
        };
        row
    }
}
