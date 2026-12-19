//! The pinned usage card. A drag is local until release. Only the computer's accepted
//! settings supply the next resting position and the version for the next edit.
use super::*;
use kuvo_box::plan_caps::{AccountCaps, Thresholds};
use kuvo_ui::limits::{Change, LimitSlider, UsageTrack, adjustable};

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
    /// A click on a ring pins its card open; on the ring whose card is pinned, it unpins and
    /// closes it. Another ring's click moves the pin there.
    pub fn click_ring(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.controls.pinned && self.card == Some(ix) {
            self.close_card(cx);
        } else {
            self.pin_card(ix, cx);
        }
    }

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
        let live = self.live;
        let started = crate::live::run(self, live, cx, request, finish);
        started.keep(&mut self.controls.task);
    }

    fn adjust_cap(&mut self, event: Change, id: &str, account: &str, minutes: u32, cx: &mut Context<Self>) {
        if self.controls.saving {
            return;
        }
        let snap = |x: f32| ((x * 20.).round() as u8).clamp(1, 20) * 5;
        // (A card shown on hover pins itself as an edit starts, as a click on its ring would: the
        // pointer leaving it mid-drag never closes it. A click on its ring unpins it.)
        if !self.controls.pinned && !matches!(event, Change::Cancel) {
            self.controls.pinned = true;
            self.opening = None;
            self.closing = None;
            self.more_closing = None;
        }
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

/// One limit's line, the one kind a card draws for every limit (`UsageTrack`): its name; at its
/// right how old its reading is where it's old, how long until it resets and the share used; under
/// them a full-width bar. The bar takes the pause handle only where a pause applies: a current
/// 5-hour or week of a signed-in account. A limit that started over since it was read (`unread`,
/// or its window `expired`) says so in the box's words, with no figure and no bar.
pub(super) fn track(
    account: &Account,
    line: &CardLine,
    unread: bool,
    now: f64,
    controls: &Controls,
    cx: &mut Context<Rings>,
) -> AnyElement {
    let key = account_key(account);
    let prefix = format!("card-{key}-line-{}", line.window);
    let started_over = unread || account.windows.iter().any(|window| window.id == line.window && window.expired);
    let stale = started_over || line_stale(account, line, now);
    let minutes = account.windows.iter().find(|window| window.id == line.window).and_then(|window| window.minutes);
    let span = match minutes {
        Some(300) => Some("5 hours"),
        Some(10080) => Some("Week"),
        _ => None,
    };
    // (Under a heading of what leads it, its span alone, set in from the heading.)
    let name = match (line.lead.as_deref(), span) {
        (Some(_), Some(span)) if line.grouped => span.to_owned(),
        (Some(_), None) if line.grouped => line.span.clone().unwrap_or_else(|| line.title.clone()),
        (Some(lead), Some(span)) => format!("{lead} · {span}"),
        (None, Some(span)) => span.to_owned(),
        _ => line.title.clone(),
    };
    let note = if started_over {
        line.words.iter().map(|word| written(word, now)).collect()
    } else if stale {
        line.age.as_ref().map(|age| written(age, now)).unwrap_or_default()
    } else {
        String::new()
    };
    let when_words = (!started_over).then(|| resets_of(line, now)).flatten();
    let reading = if started_over { 0. } else { (1. - line.left).clamp(0., 1.) };
    let c = cx.theme().colors.clone();
    let fill = if stale { c.text_faint } else { tone_color(line.tone, cx).unwrap_or(c.text_muted) };
    let how = match line.tone {
        _ if stale => "muted",
        CardTone::Danger => "danger",
        CardTone::Warning => "warning",
        _ => "calm",
    };
    // (A pause applies to a current 5-hour or week of a signed-in account alone.)
    let pause = span.zip(minutes).filter(|_| !stale).zip(account.id.clone().filter(|id| !id.is_empty()));
    let caps = controls.accepted.as_ref();
    let id = format!("usage-cap-{}", line.window);
    let preview = pause.as_ref().and_then(|_| controls.preview.as_ref()).filter(|(key, _)| key == &id).map(|(_, value)| *value);
    let dragging = preview.is_some();
    let cap = pause.as_ref().and_then(|((_, minutes), account)| {
        let field = |t: &Thresholds| if *minutes == 300 { t.session } else { t.weekly };
        preview.or_else(|| caps.and_then(|caps| caps.accounts.get(account).and_then(field).or_else(|| field(&caps.default))))
    }).unwrap_or(0);
    let off = cap == 0;
    let position = if off { 1. } else { cap as f32 / 100. };
    let track = UsageTrack {
        name: name.into(),
        note: note.clone().into(),
        reset: when_words.clone().unwrap_or_default().into(),
        usage: if started_over { String::new() } else { format!("{:.0}%", reading * 100.) }.into(),
        preview: if off { "Off".into() } else { format!("Pause at {cap}% used") }.into(),
        quiet: stale,
        slider: LimitSlider {
            reading,
            position,
            dragging,
            fill,
            ink: if dragging {
                c.accent
            } else if off {
                c.text_faint
            } else {
                c.text
            },
            selector: Some(format!("{prefix}-{}", if stale { "muted" } else { "toned" }).into()),
        },
        name_selector: Some(format!("{prefix}-name").into()),
        note_selector: (!note.is_empty()).then(|| format!("{prefix}-freshness-{note}").into()),
        percent_selector: Some(format!("{prefix}-percent-{how}").into()),
        reset_selector: Some(format!("{prefix}-when").into()),
        reset_words_selector: when_words.map(|when| format!("{prefix}-when-{when}").into()),
    };
    let weak = cx.weak_entity();
    let row_selector = prefix.clone();
    let track_selector = format!("{prefix}-track");
    let hint = "Drag to pause at a usage limit. Drag to the end to turn pausing off.";
    let saving = controls.saving;
    let row = track.row(cx, move |strip| {
        // (The meter alone, in the strip's place: no handle where no pause applies, or until
        // its edit is known, or from an older computer that offers only usage.)
        let meter = || div().mt(-space::S1).h(space::S6).flex().flex_col().justify_center()
            .child(kuvo_ui::Meter::new(reading).thin().color(fill).selector(format!("{prefix}-{}", if stale { "muted" } else { "toned" })));
        if started_over {
            let selector = format!("{prefix}-muted");
            return div().debug_selector(move || selector).h(space::S2).into_any_element();
        }
        let Some(((_, minutes), account)) = pause.filter(|_| caps.is_some()) else {
            return meter().into_any_element();
        };
        if saving {
            return strip.into_any_element();
        }
        adjustable(strip, id.clone(), dragging, position, 0.05, move |event, _, cx| {
            weak.update(cx, |this, cx| this.adjust_cap(event, &id, &account, minutes, cx)).ok();
        })
        .tooltip(move |_, cx| Tooltip::new(hint).build(cx))
        .into_any_element()
    });
    let row = if line.grouped && line.lead.is_some() { row.pl(space::S3 + GROUP_INDENT) } else { row };
    div().debug_selector(move || row_selector).child(div().debug_selector(move || track_selector).child(row)).into_any_element()
}
