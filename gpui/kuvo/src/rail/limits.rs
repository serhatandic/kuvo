//! The pinned usage card. A drag is local until release. Only the computer's accepted
//! settings supply the next resting position and the version for the next edit.
use super::*;
use kuvo_box::plan_caps::{AccountCaps, Thresholds};
use kuvo_ui::limits::{Change, LimitSlider, UsageNameParts, UsageTrack, adjustable};

#[derive(Default)]
pub(super) struct Controls {
    pub pinned: bool,
    accepted: Option<AccountCaps>,
    preview: Option<(String, u8)>,
    task: Option<Task<()>>,
    saving: bool,
    pub failure: Option<String>,
}

impl Rings {
    pub fn pin_card(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.opening = None;
        self.closing = None;
        self.more_closing = None;
        if self.card != Some(ix) {
            self.show_card(ix, cx);
        }
        self.controls.pinned = true;
        self.controls.preview = None;
        self.controls.failure = None;
        self.read_caps(cx);
        cx.notify();
    }

    pub(super) fn read_caps(&mut self, cx: &mut Context<Self>) {
        if self.card.is_some() && !self.controls.saving && self.controls.preview.is_none() && self.controls.task.is_none() {
            let client = self.client.clone();
            self.cap_request(false, move || client.account_caps(), cx);
        }
    }

    fn cap_request(
        &mut self,
        saving: bool,
        request: impl FnOnce() -> kuvo_box::Result<Option<AccountCaps>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.controls.saving = saving;
        let finish = move |this: &mut Self, reply: kuvo_box::Result<Option<AccountCaps>>, cx: &mut Context<Self>| {
            this.controls.task = None;
            this.controls.saving = false;
            match reply {
                Ok(caps) => this.controls.accepted = caps,
                Err(error) => {
                    this.controls.accepted = None;
                    this.controls.failure = Some(kuvo_box::accounts::said(&error));
                    if saving {
                        this.read_caps(cx);
                    }
                }
            }
            cx.notify();
        };
        if self.live {
            self.controls.task = Some(cx.spawn(async move |this, cx| {
                let reply = cx.background_executor().spawn(async move { request() }).await;
                this.update(cx, |this, cx| finish(this, reply, cx)).ok();
            }));
        } else {
            finish(self, request(), cx);
        }
    }

    fn adjust_cap(&mut self, event: Change, id: &str, account: &str, minutes: u32, cx: &mut Context<Self>) {
        if self.controls.saving {
            return;
        }
        let snap = |x: f32| ((x * 20.).round() as u8).clamp(1, 20) * 5;
        self.controls.failure = None;
        match event {
            Change::Preview(x) => self.controls.preview = Some((id.to_owned(), snap(x))),
            Change::Cancel => self.controls.preview = None,
            Change::Commit(x) => {
                self.controls.preview = None;
                let Some(caps) = &self.controls.accepted else { return };
                let based = caps.based.clone();
                let client = self.client.clone();
                let account = account.to_owned();
                let percent = snap(x) % 100;
                self.cap_request(true, move || client.set_account_cap(&account, minutes, percent, based), cx);
            }
        }
        cx.notify();
    }
}

pub(super) fn track(
    account: &Account,
    line: &CardLine,
    now: f64,
    controls: &Controls,
    cx: &mut Context<Rings>,
) -> Option<AnyElement> {
    if line_stale(account, line, now) {
        return None;
    }
    let window = account.windows.iter().find(|window| window.id == line.window && !window.expired)?;
    let minutes = window.minutes?;
    let key = account_key(account);
    let account = account.id.clone().filter(|id| !id.is_empty())?;
    let caps = controls.accepted.as_ref();
    let field = |t: &Thresholds| if minutes == 300 { t.session } else { t.weekly };
    let name = match minutes {
        300 => "5 hours",
        10080 => "Week",
        _ => return None,
    };
    let name = match &line.lead {
        Some(lead) if !line.grouped => format!("{lead} · {name}"),
        _ => name.to_owned(),
    };
    let id = format!("usage-cap-{}", line.window);
    let preview = controls.preview.as_ref().filter(|(key, _)| key == &id).map(|(_, value)| *value);
    let dragging = preview.is_some();
    let cap = preview.or_else(|| caps.and_then(|caps| caps.accounts.get(&account).and_then(field).or_else(|| field(&caps.default)))).unwrap_or(0);
    let off = cap == 0;
    let position = if off { 1. } else { cap as f32 / 100. };
    let when_words = resets_of(line, now);
    let reset = when_words
        .as_ref()
        .map(|when| {
            let relative = line.resets.as_ref().is_some_and(|word| word.written_as.as_deref() == Some("in"));
            if relative { format!("Resets in {when}") } else { format!("Resets {when}") }
        })
        .unwrap_or_default();
    let reading = (1. - line.left).clamp(0., 1.);
    let c = &cx.theme().colors;
    let prefix = format!("card-{key}-line-{}", line.window);
    let how = match line.tone {
        CardTone::Danger => "danger",
        CardTone::Warning => "warning",
        _ => "calm",
    };
    let name_parts = match (line.lead.as_deref(), line.span.as_deref()) {
        (Some(lead), Some(span)) if !line.grouped => Some(UsageNameParts {
            lead: lead.into(),
            span: span.into(),
            lead_selector: Some(format!("{prefix}-name-lead").into()),
            span_selector: Some(format!("{prefix}-name-span").into()),
        }),
        _ => None,
    };
    let track = UsageTrack {
        name: name.into(),
        reset: reset.into(),
        usage: format!("{:.0}%", reading * 100.).into(),
        preview: if off { "Off".into() } else { format!("Pause at {cap}% used") }.into(),
        slider: LimitSlider {
            reading,
            position,
            dragging,
            fill: tone_color(line.tone, cx).unwrap_or(c.text_muted),
            ink: if dragging {
                c.accent
            } else if off {
                c.text_faint
            } else {
                c.text
            },
            selector: Some(format!("{prefix}-toned").into()),
        },
        name_selector: Some(format!("{prefix}-name").into()),
        name_parts,
        percent_selector: Some(format!("{prefix}-percent-{how}").into()),
        reset_selector: Some(format!("{prefix}-when").into()),
        reset_words_selector: when_words.map(|when| format!("{prefix}-when-{when}").into()),
    };
    let weak = cx.weak_entity();
    let row_selector = prefix.clone();
    let hint = "Drag to pause at a usage limit. Drag to the end to turn pausing off.";
    Some(
        track
            .row(cx, |strip| {
                if caps.is_none() {
                    // Keep the same layout while the edit is loading, or when an older
                    // computer offers only usage. No thumb until we know its position.
                    return div().mt(-space::S1).h(space::S6).flex().flex_col().justify_center()
                        .child(kuvo_ui::Meter::new(reading).thin().color(tone_color(line.tone, cx).unwrap_or(c.text_muted))).into_any_element();
                }
                if controls.saving {
                    return strip.into_any_element();
                }
                adjustable(strip, id.clone(), dragging, position, 0.05, move |event, _, cx| {
                    weak.update(cx, |this, cx| this.adjust_cap(event, &id, &account, minutes, cx)).ok();
                })
                .tooltip(move |_, cx| Tooltip::new(hint).build(cx))
                .into_any_element()
            })
            .debug_selector(move || row_selector.clone())
            .into_any_element(),
    )
}
