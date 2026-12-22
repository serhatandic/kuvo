//! The pinned usage card. A drag is local until release. Only the computer's accepted
//! settings supply the next resting position and the version for the next edit.
use super::*;
use kuvo_box::plan_caps::{AccountCaps, Thresholds};
use kuvo_ui::limits::{Change, Pause, Reading, UsageTrack};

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
            this.controls.preview = None;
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
                // (It stays where it was let go while it's saved.)
                self.controls.preview = self.controls.accepted.is_some().then(|| (id.to_owned(), snap(x)));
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

/// An account's limits, in the box's order, then those it has no figure for.
pub(super) fn rows(account: &Account, card: &Card, now: f64, state: &CardState, cx: &mut Context<Rings>) -> Vec<AnyElement> {
    let pointed = |line: &CardLine| state.pointed.as_deref() == Some(line.window.as_str());
    card.lines.iter().chain(&card.unread).map(|line| track(account, line, now, state.controls, pointed(line), cx)).collect()
}

/// One limit's row, the one kind a card draws for every limit (`UsageTrack`), in the box's words.
/// It takes the pause handle only where the box says a pause can be set on it.
fn track(account: &Account, line: &CardLine, now: f64, controls: &Controls, pointed: bool, cx: &mut Context<Rings>) -> AnyElement {
    let id = format!("card-{}-line-{}", account_key(account), line.window);
    // (Its reset passed since the box was last heard: what's used since isn't known.)
    let started_over = line.resets.as_ref().and_then(|word| word.at).is_some_and(|at| at <= now);
    let unread = line.unread || started_over || account.windows.iter().any(|window| window.id == line.window && window.expired);
    let words = if started_over { "reset since last read".to_owned() } else { says(line, unread, now) };
    let used = (!unread).then(|| (1. - line.left).clamp(0., 1.));
    let reading = match line.tone {
        _ if line_stale(account, line, now) => Reading::Old,
        CardTone::Danger => Reading::UsedUp,
        _ if line.paused => Reading::Paused,
        CardTone::Warning => Reading::Near,
        CardTone::Calm => Reading::Calm,
        CardTone::Unknown => Reading::Old,
    };
    let pause = pause_of(account, line, reading, controls).filter(|_| used.is_some()).zip(account.id.clone().filter(|id| !id.is_empty())).and_then(|(pause, row)| {
        // (Never offered before the pauses set are known, or by a computer that can't set one.)
        let caps = controls.accepted.as_ref();
        let field = |t: &Thresholds| if pause.minutes == 300 { t.session } else { t.weekly };
        let slider = format!("{row} {}", line.window);
        let moved = controls.preview.as_ref().filter(|(moved, _)| *moved == slider).map(|(_, percent)| *percent);
        let percent = moved.or_else(|| caps.and_then(|caps| caps.accounts.get(&row).and_then(field))).unwrap_or(pause.percent);
        let at = (1..100).contains(&percent).then(|| percent as f32 / 100.);
        if caps.is_none() || controls.saving {
            return at.map(|at| Pause { at: Some(at), dragging: false, change: None });
        }
        let weak = cx.weak_entity();
        Some(Pause::new(at, moved.is_some(), move |event, _, cx| {
            weak.update(cx, |this, cx| this.adjust_cap(event, &slider, &row, pause.minutes, cx)).ok();
        }))
    });
    UsageTrack::new(id, name_of(account, line), used, reading).words(words).pause(pause).pointed(pointed).into_any_element()
}

/// COMPAT(2027-03-11): a box from before `name` sends the title and the window's minutes. Goes with
/// the app's other old-box fallbacks.
fn name_of(account: &Account, line: &CardLine) -> String {
    if let Some(name) = line.name.clone().filter(|name| !name.is_empty()) {
        return name;
    }
    let span = match minutes_of(account, line) {
        Some(300) => "5 hours",
        Some(10080) => "Week",
        _ => return line.title.clone(),
    };
    line.lead.as_deref().map_or_else(|| span.to_owned(), |lead| format!("{lead} · {span}"))
}

/// COMPAT(2027-03-11): a box from before `says` sends its reset and its age apart, and a sentence
/// where there's no figure. Goes with the app's other old-box fallbacks.
fn says(line: &CardLine, unread: bool, now: f64) -> String {
    if !line.says.is_empty() || line.name.is_some() {
        return line.says.iter().map(|word| written(word, now)).collect();
    }
    if unread {
        return line.words.iter().map(|word| written(word, now)).collect();
    }
    line.resets.as_ref().map(|word| format!("resets in {}", written(word, now))).unwrap_or_default()
}

/// COMPAT(2027-03-11): a box from before `pause` leaves it to the app: a current 5 hours or week
/// takes one. Goes with the app's other old-box fallbacks.
fn pause_of(account: &Account, line: &CardLine, reading: Reading, controls: &Controls) -> Option<kuvo_box::areas::LinePause> {
    if line.pause.is_some() || line.name.is_some() {
        return line.pause;
    }
    let minutes = minutes_of(account, line).filter(|minutes| matches!(minutes, 300 | 10080))?;
    let default = controls.accepted.as_ref().and_then(|caps| if minutes == 300 { caps.default.session } else { caps.default.weekly });
    (reading != Reading::Old && line.lead.is_none()).then_some(kuvo_box::areas::LinePause { minutes, percent: default.unwrap_or(0) })
}

fn minutes_of(account: &Account, line: &CardLine) -> Option<u32> {
    account.windows.iter().find(|window| window.id == line.window).and_then(|window| window.minutes)
}
