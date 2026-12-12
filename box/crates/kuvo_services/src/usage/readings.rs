//! One accepted reading drives both notice transitions and the menu. Rejected observations
//! never affect either, including the pace trail.
use super::limits::Provider;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MINUTE: u64 = 60_000;
pub const REFRESH_INTERVAL_MS: u64 = 5 * MINUTE;
pub const IDLE_READ_MS: u64 = 15 * MINUTE;
pub(crate) const FRESH_WINDOW_MS: u64 = 2 * IDLE_READ_MS;
const JITTER: u64 = 5 * MINUTE;
// Confidence in a raw early refill has a different purpose from the
// display's age; it still needs corroboration inside this horizon.
const CORROBORATE_MS: u64 = 30 * MINUTE;
const DROP: f64 = 0.02;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Turn,
    Usage,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub id: String,
    pub used: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<super::plan_facts::Amount>,
    pub read: u64,
    pub source: Source,
}
impl Window {
    /// A weekly-only Codex plan can put the week in the first slot.
    /// Match the native reader even for cached log records and older peers.
    pub(super) fn canonicalize_codex_slot(&mut self) {
        let slot = match self.minutes {
            Some(300) => "primary",
            Some(10080) => "secondary",
            _ => return,
        };
        if matches!(self.id.as_str(), "primary" | "secondary") {
            self.id = slot.into();
        } else if let Some((prefix, "primary" | "secondary")) = self.id.rsplit_once('.') {
            self.id = format!("{prefix}.{slot}");
        }
    }
    fn valid(&self) -> bool {
        !self.id.is_empty() && self.used.is_finite()
    }
    pub(super) fn valid_kept(&self) -> bool {
        self.valid() && (0.0..=1.0).contains(&self.used)
    }
    /// Makers can name the same plan window differently (for example an
    /// engine and its native CLI). Its semantic identity is what it counts
    /// and how long it lasts; only nameless, spanless limits fall back to ID.
    pub(crate) fn limit_key(&self) -> String {
        if self.model.is_none() && self.name.is_none() && self.minutes.is_none() {
            return format!("id:{}", self.id);
        }
        format!(
            "{}|{}|{}",
            self.model.as_deref().unwrap_or_default().to_lowercase(),
            self.name.as_deref().unwrap_or_default(),
            self.minutes.map(|m| m.to_string()).unwrap_or_default()
        )
    }
    pub(crate) fn age_deadline(&self) -> Option<u64> {
        self.minutes
            .filter(|m| *m > 0)
            .map(|m| self.read.saturating_add(u64::from(m) * MINUTE))
    }
    pub fn aged_out(&self, now: u64) -> bool {
        self.age_deadline().is_some_and(|at| at <= now)
    }
    /// A window is current independently of whether the last request succeeded.
    pub(crate) fn usable_at(&self, now: u64) -> bool {
        self.read <= now && self.valid_kept() && !self.expired(now) && !self.aged_out(now)
    }
    pub(crate) fn fresh_until(&self) -> u64 {
        self.read
            .saturating_add(FRESH_WINDOW_MS)
            .min(self.resets_at.unwrap_or(u64::MAX))
            .min(self.age_deadline().unwrap_or(u64::MAX))
    }
    pub fn fresh(&self, now: u64) -> bool {
        self.usable_at(now) && now < self.fresh_until()
    }
    pub fn expired(&self, now: u64) -> bool {
        self.resets_at.is_some_and(|at| at <= now)
    }
    /// The OpenCode Go mapper alone drops the rolling reset when the maker
    /// explicitly reports an untouched five-hour session. This is an actual
    /// idle observation, not a missing field that can inherit an old reset.
    fn go_session_idle(&self) -> bool {
        self.id == "rolling"
            && self.minutes == Some(300)
            && self.source == Source::Usage
            && self.resets_at.is_none()
            && self.used == 0.0
    }
    fn go_session_pair(&self, next: &Self) -> bool {
        self.id == "rolling" && next.id == "rolling"
            && self.minutes == Some(300) && next.minutes == Some(300)
            && self.source == Source::Usage && next.source == Source::Usage
    }
    fn go_session_reanchored(&self, next: &Self) -> bool {
        self.go_session_pair(next)
            && self.resets_at != next.resets_at
            && (self.resets_at.is_some() || self.go_session_idle())
            && (next.resets_at.is_some() || next.go_session_idle())
    }
    /// Accepted observations may normalize small forward reset jitter, or keep
    /// the previously known reset when a response omitted it.
    pub(super) fn same_observation(&self, observed: &Self) -> bool {
        self.limit_key() == observed.limit_key()
            && self.read == observed.read
            && self.used == observed.used
            && self.source == observed.source
            && (self.resets_at == observed.resets_at
                || match (self.resets_at, observed.resets_at) {
                    (Some(before), Some(after)) => after >= before && after - before <= JITTER
                        || self.source == Source::Usage && before.abs_diff(after) <= 2_000,
                    (Some(_), None) => !observed.go_session_idle(),
                    _ => false,
                })
    }
    pub fn title(&self) -> String {
        if let Some(name) = self.name.as_ref().or(self.model.as_ref()) {
            return name.clone();
        }
        match self.minutes {
            Some(300) => "Session".into(),
            Some(10080) => "Weekly".into(),
            Some(40000..=45000) => "Monthly".into(),
            Some(n) if n >= 1440 => format!("{}-day", n / 1440),
            Some(n) if n >= 60 => format!("{}-hour", n / 60),
            _ => "Limit".into(),
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum Milestone {
    UnderTenPercent,
    HealthyToClose,
    CloseToRunningOut,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize, Serialize)]
enum Pace {
    #[default]
    Unknown,
    Healthy,
    Close,
    RunsOut,
}
/// The TypeScript peer state carries decisions even after their notice facts
/// are no longer within the ten-minute catch-up window.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeBucket {
    Untracked,
    Healthy,
    Close,
    RunningOut,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    pub fired: BTreeSet<Milestone>,
    pub previous: NoticeBucket,
    pub under: bool,
    pub primed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub counts: BTreeMap<Milestone, u32>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Sample {
    at: u64,
    used: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trail {
    pub current: Window,
    /// Old Codex logs and authenticated turn events both used Source::Turn.
    /// Only the box's authenticated turn path may set this local proof.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) codex_account_proven: bool,
    // An uncorroborated early refill is not a current reading.
    candidate: Option<Window>,
    samples: Vec<Sample>,
    pace: Pace,
    fired: BTreeSet<Milestone>,
    #[serde(default)]
    counts: BTreeMap<Milestone, u32>,
    // A real recovery can re-arm a milestone; tiny jitter cannot.
    #[serde(default)]
    rearmed: BTreeMap<Milestone, u64>,
    #[serde(default)]
    recovering: BTreeMap<Milestone, u64>,
    #[serde(default)]
    notice_under: Option<bool>,
    #[serde(default)]
    notice_pace: Option<Pace>,
    #[serde(default)]
    notice_dormant: bool,
}
/// Local and per-peer projections keep the maker's real window ID. Look up
/// equivalent limits by meaning before accepting a new observation.
pub(super) fn equivalent_trail(
    trails: &BTreeMap<String, Trail>,
    window: &Window,
) -> Option<String> {
    let key = window.limit_key();
    if trails
        .get(&window.id)
        .is_some_and(|trail| trail.current.limit_key() == key)
    {
        return Some(window.id.clone());
    }
    trails
        .iter()
        .find(|(_, trail)| trail.current.limit_key() == key)
        .map(|(id, _)| id.clone())
}
/// Where an accepted window is headed at its recent pace: what notices and the card both say.
enum Projection {
    Unknown,
    Lasts { close: bool },
    RunsOut { at: f64, reset: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardPrediction {
    UsedUp,
    RunsOut { at: u64, reset: u64 },
    Lasts,
}
impl Trail {
    /// A persisted trail is not a maker observation. Refuse impossible
    /// ratios and out-of-order/future samples before they enter a projection.
    pub(super) fn valid_kept(&self) -> bool {
        self.current.valid_kept()
            && self.candidate.as_ref().is_none_or(Window::valid_kept)
            && self
                .samples
                .iter()
                .all(|s| s.at <= self.current.read && (0.0..=1.0).contains(&s.used))
            && self.samples.windows(2).all(|pair| pair[0].at <= pair[1].at)
    }
    /// A card's estimate uses the very same accepted, current-window samples as notices.
    pub fn card_prediction(&self, now: u64) -> Option<CardPrediction> {
        let w = &self.current;
        if !w.fresh(now) {
            return None;
        }
        if w.used >= 0.995 {
            return Some(CardPrediction::UsedUp);
        }
        if self.samples.last()?.at != w.read {
            return None;
        }
        // The notices' own verdict: a card never says it lasts while a notice says it runs out.
        match self.projection() {
            Projection::Unknown => None,
            Projection::Lasts { .. } => Some(CardPrediction::Lasts),
            Projection::RunsOut { at, reset } => {
                let rounded = (at / (5 * MINUTE) as f64).round() as u64 * (5 * MINUTE);
                Some(CardPrediction::RunsOut {
                    at: rounded.max(now),
                    reset,
                })
            }
        }
    }
    pub fn new(mut first: Window) -> Option<Self> {
        if !first.valid() {
            return None;
        }
        first.used = first.used.clamp(0.0, 1.0);
        let mut trail = Self {
            current: first,
            codex_account_proven: false,
            candidate: None,
            samples: vec![],
            pace: Pace::Unknown,
            fired: BTreeSet::new(),
            counts: BTreeMap::new(),
            rearmed: BTreeMap::new(),
            recovering: BTreeMap::new(),
            notice_under: None,
            notice_pace: None,
            notice_dormant: false,
        };
        trail.note();
        trail.notice_under = Some(trail.current.used > 0.9);
        trail.notice_pace = Some(trail.pace);
        Some(trail)
    }
    /// Before first use a maker can give zero with a provisional reset one
    /// full period away. The first use starts the actual window later.
    /// This cannot be an early refill: no allowance was spent in the old
    /// reading. Keep the usual checks for backwards or implausible resets.
    fn unspent_reset_moves_later(&self, next: &Window, now: u64) -> bool {
        let old = &self.current;
        old.used == 0.
            && next.read > old.read
            && next.usable_at(now)
            && next.limit_key() == old.limit_key()
            && old.resets_at.zip(next.resets_at).is_some_and(|(before, after)| {
                after > before
                    && next.age_deadline().is_some_and(|end| after <= end.saturating_add(JITTER))
            })
    }
    /// Antigravity's direct readings move a reset without starting another
    /// window: by a second or two between answers, and forward for as long as
    /// the limit is untouched. Bring both to the same reset, then let the
    /// usual checks decide about the reading itself.
    fn align_antigravity_reset(&mut self, next: &mut Window, now: u64) {
        self.normalize_direct_reset(next);
        if self.current.source == Source::Usage
            && next.source == Source::Usage
            && !self.current.expired(next.read)
            && self.unspent_reset_moves_later(next, now)
        {
            self.clear_fired();
            self.current.resets_at = next.resets_at;
        }
    }

    pub(super) fn observe_for(
        &mut self,
        provider: &Provider,
        mut next: Window,
        toggles: Option<&BTreeSet<Milestone>>,
        now: u64,
    ) -> Option<Vec<Milestone>> {
        match provider {
            Provider::Claude => self.observe_claude(next, toggles),
            Provider::Codex if self.unspent_reset_moves_later(&next, now) => {
                *self = Self::new(next)?;
                if toggles.is_none() {
                    self.hide_notice();
                }
                Some(vec![])
            }
            Provider::Antigravity => {
                self.align_antigravity_reset(&mut next, now);
                self.observe_visible(next, toggles)
            }
            _ => self.observe_visible(next, toggles),
        }
    }

    pub(super) fn merge_for(&mut self, provider: &Provider, candidate: &Self, now: u64) {
        match provider {
            Provider::Claude => self.merge_claude_accepted(candidate, now),
            Provider::Codex if self.unspent_reset_moves_later(&candidate.current, now) => {
                *self = candidate.clone();
            }
            Provider::Antigravity => {
                let mut candidate = candidate.clone();
                self.align_antigravity_reset(&mut candidate.current, now);
                self.merge_accepted(&candidate, now);
            }
            _ => self.merge_accepted(candidate, now),
        }
    }

    // A reset never goes backwards. Small forward jitter is treated as belonging to
    // the same window. A large jump requires a drop and either the expected boundary
    // passing or a second consistent reading of an early refill.
    pub fn observe(
        &mut self,
        mut next: Window,
        toggles: &BTreeSet<Milestone>,
    ) -> Option<Vec<Milestone>> {
        let old = &self.current;
        if !next.valid() || next.limit_key() != old.limit_key() || next.read <= old.read {
            return None;
        }
        next.used = next.used.clamp(0.0, 1.0);
        // Go rounds its rolling reset to seconds. Preserve the warning and
        // pace history for that same instant, in either direction.
        if old.go_session_pair(&next)
            && old.resets_at.zip(next.resets_at)
                .is_some_and(|(before, after)| before.abs_diff(after) <= 2_000)
        {
            next.resets_at = old.resets_at;
        }
        let mut restarted = false;
        let mut corrected = false;
        match (old.resets_at, next.resets_at) {
            // Go's rolling reset follows the oldest call, not a fixed
            // five-hour period. The next maker answer can be reanchored even
            // if this computer missed an intervening idle reading. The
            // mapper proves the idle placeholder; neither transition is an
            // uncorroborated refill of the previous window.
            _ if old.go_session_reanchored(&next) => restarted = true,
            (Some(before), Some(after)) if after < before => return None,
            (Some(before), Some(after)) if after > before.saturating_add(JITTER) => {
                // Once the old window has reset, its next is taken as first read, whenever the
                // maker says it began. Before then, a later window needs a drop and a second
                // matching reading: an early refill, or the accepted window was never the current
                // one (another sign-in's reading of an older window, before a reset was used).
                // Refusing it for good would keep that older reading until it resets.
                if next.read < before {
                    if next.used >= old.used - DROP {
                        self.candidate = None;
                        return None;
                    }
                }
                if next.read < before && next.read.saturating_sub(old.read) <= CORROBORATE_MS {
                    let same_window =
                        |c: &Window| c.resets_at.is_some_and(|at| at.abs_diff(after) <= JITTER);
                    let corroborated = self.candidate.as_ref().is_some_and(|candidate| {
                        same_window(candidate)
                            && next.read >= candidate.read.saturating_add(MINUTE)
                            && next.used >= candidate.used
                    });
                    if !corroborated {
                        if self
                            .candidate
                            .as_ref()
                            .is_none_or(|c| !same_window(c) || next.used < c.used)
                        {
                            self.candidate = Some(next);
                        }
                        return None;
                    }
                }
                restarted = true;
            }
            (Some(before), _) => {
                // Small timing noise must not create a new window or change its pace.
                next.resets_at = Some(before);
                if next.used < old.used - DROP {
                    let corroborated = self.candidate.as_ref().is_some_and(|candidate| {
                        candidate.resets_at == Some(before)
                            && next.read >= candidate.read.saturating_add(MINUTE)
                            && (next.used - candidate.used).abs() <= DROP
                    });
                    if !corroborated {
                        if self.candidate.as_ref().is_none_or(|c| {
                            c.resets_at != Some(before) || (c.used - next.used).abs() > DROP
                        }) {
                            self.candidate = Some(next);
                        }
                        return None;
                    }
                    corrected = true;
                }
            }
            (None, Some(_)) => {
                self.samples.clear();
            }
            _ => {}
        }
        self.candidate = None;
        let was_under = self.notice_under.unwrap_or(old.used > 0.9);
        let before = self.notice_pace.unwrap_or(self.pace);
        let now = next.read;
        let under = next.used > 0.9;
        if restarted || corrected {
            self.samples.clear();
            self.pace = Pace::Unknown;
            self.recovering.clear();
            if restarted {
                self.clear_fired();
            }
        }
        self.current = next;
        self.codex_account_proven = false;
        self.note();
        if restarted {
            self.notice_under = Some(under);
            self.notice_pace = Some(self.pace);
            return Some(vec![]);
        }
        if corrected {
            // Only the corroborated correction (two matching, lower reads at
            // least a minute apart) can rearm Almost Out within a window.
            if self.current.used <= 0.9 - DROP {
                self.rearm(Milestone::UnderTenPercent, now);
                self.notice_under = Some(false);
            } else if under {
                self.notice_under = Some(true);
            }
            return Some(vec![]);
        }
        // A pace warning comes again only after the pace has stayed better for as long as the pace
        // is judged over: a pause in steady use is no new state.
        let settled = self.lookback();
        for (milestone, recovered) in [
            (Milestone::HealthyToClose, self.pace == Pace::Healthy),
            (
                Milestone::CloseToRunningOut,
                matches!(self.pace, Pace::Healthy | Pace::Close),
            ),
        ] {
            if recovered && self.fired.contains(&milestone) {
                let since = *self.recovering.entry(milestone).or_insert(now);
                if now.saturating_sub(since) >= settled {
                    self.rearm(milestone, now);
                }
            } else {
                self.recovering.remove(&milestone);
            }
        }
        let mut notices = vec![];
        let mut cross = |milestone, crossed| {
            if crossed && toggles.contains(&milestone) && self.fired.insert(milestone) {
                let count = self.counts.entry(milestone).or_default();
                *count = count.saturating_add(1);
                notices.push(milestone);
                true
            } else {
                false
            }
        };
        let under_fired = cross(Milestone::UnderTenPercent, !was_under && under);
        let close = cross(
            Milestone::HealthyToClose,
            before < Pace::Close && self.pace == Pace::Close,
        );
        let running = cross(
            Milestone::CloseToRunningOut,
            before < Pace::RunsOut && self.pace == Pace::RunsOut,
        );
        if under_fired
            || !under && !self.fired.contains(&Milestone::UnderTenPercent)
            || under && was_under
        {
            self.notice_under = Some(under);
        }
        if self.pace != Pace::Unknown && (self.pace <= before || close || running) {
            self.notice_pace = Some(self.pace);
        }
        Some(notices)
    }
    /// A peer sends its already accepted reading, not a raw provider sample.
    /// Keep the ordinary reset/corroboration checks while the previous reading
    /// is current. But a stale accepted snapshot must not veto a later valid
    /// observation of the same or a newer maker window indefinitely.
    pub(super) fn merge_accepted(&mut self, candidate: &Self, now: u64) {
        let next = &candidate.current;
        let old = &self.current;
        if next.limit_key() != old.limit_key() || !next.valid_kept() || next.read > now {
            return;
        }
        // A reset/expired observation cannot displace a still-usable one,
        // whatever order computers sent them in. Keep its notice decisions.
        if !next.usable_at(now) && old.usable_at(now) {
            self.merge_fired(candidate);
            return;
        }
        let replace_invalid = next.usable_at(now) && !old.usable_at(now);
        let rank = |window: &Window| {
            (window.source == Source::Usage, window.go_session_idle(), window.resets_at)
        };
        let replace_tie = next.read == old.read
            && next.usable_at(now)
            && (rank(next) > rank(old) || rank(next) == rank(old) && next.used > old.used);
        // A direct maker snapshot has already passed the reader's account
        // proof. Within the same window a newer accepted value wins, even
        // when usage falls after a correction.
        let replace_same_window = next.source == Source::Usage
            && next.read > old.read
            && next.usable_at(now)
            && next.resets_at == old.resets_at;
        let replace_stale = next.read > old.read
            && next.usable_at(now)
            && (!old.fresh(next.read) || next.fresh(now) && !old.fresh(now))
            && match (old.resets_at, next.resets_at) {
                (Some(before), Some(after)) => after >= before,
                (Some(_), None) => false,
                _ => true,
            };
        if replace_invalid
            || replace_tie
            || self.observe(next.clone(), &BTreeSet::new()).is_none()
                && (replace_stale || replace_same_window)
        {
            let mut replacement = candidate.clone();
            replacement.merge_fired(self);
            if next.resets_at == self.current.resets_at
                && next.used < self.current.used - DROP
                && next.used <= 0.9 - DROP
            {
                replacement.rearm(Milestone::UnderTenPercent, next.read);
                replacement.notice_under = Some(false);
            }
            *self = replacement;
        }
        self.merge_fired(candidate);
    }
    /// Claude's full OAuth/CLI usage reading is authoritative while fresh.
    /// Turn events are useful when we have no current maker reading, but use
    /// coarser reset timestamps and may report a cached limit. A later direct
    /// read can correct those timestamps in either direction.
    fn normalize_direct_reset(&self, next: &mut Window) {
        // The maker can vary the fractional seconds of a reset between
        // direct responses. It remains the same window (and notice history).
        if self.current.source == Source::Usage && next.source == Source::Usage
            && self.current.resets_at.zip(next.resets_at)
                .is_some_and(|(old, new)| old.abs_diff(new) <= 2_000)
        {
            next.resets_at = self.current.resets_at;
        }
    }
    fn claude_preference(&self, next: &Window, now: u64) -> Option<bool> {
        let old = &self.current;
        if next.limit_key() != old.limit_key() || !next.usable_at(now) {
            return None;
        }
        match (old.source, next.source) {
            (Source::Usage, Source::Turn) if old.fresh(now) => Some(false),
            (Source::Turn, Source::Usage) if next.fresh(now) || next.read > old.read => Some(true),
            (Source::Usage, Source::Usage) if next.read > old.read
                && next.resets_at != old.resets_at => Some(true),
            _ => None,
        }
    }
    pub(super) fn merge_claude_accepted(&mut self, candidate: &Self, now: u64) {
        let mut candidate = candidate.clone();
        self.normalize_direct_reset(&mut candidate.current);
        match self.claude_preference(&candidate.current, now) {
            Some(true) => {
                let mut replacement = candidate.clone();
                replacement.merge_fired(self);
                *self = replacement;
            }
            Some(false) => self.merge_fired(&candidate),
            None => self.merge_accepted(&candidate, now),
        }
    }
    pub(super) fn observe_claude(
        &mut self,
        mut next: Window,
        toggles: Option<&BTreeSet<Milestone>>,
    ) -> Option<Vec<Milestone>> {
        self.normalize_direct_reset(&mut next);
        match self.claude_preference(&next, next.read.max(self.current.read)) {
            Some(false) => None,
            Some(true) => {
                let mut replacement = Self::new(next)?;
                replacement.merge_fired(self);
                if toggles.is_none() {
                    replacement.hide_notice();
                }
                *self = replacement;
                Some(vec![])
            }
            None => {
                let direct_correction = self.current.source == Source::Usage && next.source == Source::Usage
                    && next.read > self.current.read && next.resets_at == self.current.resets_at
                    && next.used < self.current.used - DROP;
                let result = self.observe_visible(next.clone(), toggles);
                if result.is_none() && direct_correction {
                    let candidate = Self::new(next)?;
                    self.merge_accepted(&candidate, candidate.current.read);
                    if toggles.is_none() {
                        self.hide_notice();
                    }
                    return Some(vec![]);
                }
                result
            }
        }
    }
    /// Hiding a metric makes its notice baseline dormant, without destroying
    /// the accepted reading or occurrence counters. A subsequent visible
    /// reading primes the baseline; merely disabling a trigger does not.
    pub(crate) fn hide_notice(&mut self) {
        self.notice_dormant = true;
        for milestone in [
            Milestone::UnderTenPercent,
            Milestone::HealthyToClose,
            Milestone::CloseToRunningOut,
        ] {
            if self.fired.remove(&milestone) {
                self.rearmed.insert(milestone, self.current.read);
            }
        }
        self.recovering.clear();
    }
    pub(super) fn notice_is_dormant(&self) -> bool {
        self.notice_dormant
    }
    pub fn observe_visible(
        &mut self,
        next: Window,
        toggles: Option<&BTreeSet<Milestone>>,
    ) -> Option<Vec<Milestone>> {
        let Some(toggles) = toggles else {
            let accepted = self.observe(next, &BTreeSet::new());
            self.hide_notice();
            return accepted.map(|_| vec![]);
        };
        if self.notice_dormant {
            let accepted = self.observe(next, &BTreeSet::new())?;
            debug_assert!(accepted.is_empty());
            self.notice_dormant = false;
            self.notice_under = Some(self.current.used > 0.9);
            self.notice_pace = Some(self.pace);
            return Some(vec![]);
        }
        self.observe(next, toggles)
    }
    fn lookback(&self) -> u64 {
        self.current.minutes.map_or(60 * MINUTE, |m| {
            (u64::from(m) * MINUTE / 5).clamp(30 * MINUTE, 1440 * MINUTE)
        })
    }
    fn note(&mut self) {
        let stretch = self.lookback();
        let now = self.current.read;
        if self.current.expired(now) {
            self.pace = Pace::Unknown;
            return;
        }
        let bucket = |at| at / (stretch / 24);
        if self.samples.len() >= 2 && bucket(self.samples[self.samples.len() - 2].at) == bucket(now)
        {
            self.samples.pop();
        }
        self.samples.push(Sample {
            at: now,
            used: self.current.used,
        });
        self.samples
            .retain(|s| s.at >= now.saturating_sub(2 * stretch));
        self.pace = self.project();
    }
    fn project(&self) -> Pace {
        match self.projection() {
            Projection::Unknown => Pace::Unknown,
            Projection::Lasts { close: false } => Pace::Healthy,
            Projection::Lasts { close: true } => Pace::Close,
            Projection::RunsOut { .. } => Pace::RunsOut,
        }
    }
    fn projection(&self) -> Projection {
        let window = &self.current;
        let Some(reset) = window.resets_at else {
            return Projection::Unknown;
        };
        let Some(period) = window
            .minutes
            .map(|m| u64::from(m) * MINUTE)
            .filter(|p| *p > 0)
        else {
            return Projection::Unknown;
        };
        if window.expired(window.read) {
            return Projection::Unknown;
        }
        if window.used >= 0.995 {
            return Projection::RunsOut {
                at: window.read as f64,
                reset,
            };
        }
        // Estimate only from real samples of this accepted window, never previous windows
        // nor fictitious usage at the beginning of a time period.
        let stretch = self.lookback();
        let start = reset.saturating_sub(period);
        let mut recent = self.samples.iter().filter(|s| {
            s.at >= start && s.at >= window.read.saturating_sub(stretch) && s.at <= window.read
        });
        let Some(first) = recent.next() else {
            return Projection::Unknown;
        };
        if recent.count() < 2 || window.read - first.at < (15 * MINUTE).max(stretch / 4) {
            return Projection::Unknown;
        }
        let slope = (window.used - first.used) / (window.read - first.at) as f64;
        let projected = window.used + slope * reset.saturating_sub(window.read) as f64;
        if projected >= 1.0 {
            Projection::RunsOut {
                at: window.read as f64 + (1. - window.used) / slope,
                reset,
            }
        } else {
            Projection::Lasts {
                close: projected > 0.9,
            }
        }
    }
    /// Wake only for a known reset or an estimate of the 90% crossing.
    /// A wake confirms with the maker; it is not itself a new reading.
    pub fn notice_state(&self) -> NoticeState {
        let previous = match if self.notice_dormant {
            Pace::Unknown
        } else {
            self.notice_pace.unwrap_or(self.pace)
        } {
            Pace::Unknown => NoticeBucket::Untracked,
            Pace::Healthy => NoticeBucket::Healthy,
            Pace::Close => NoticeBucket::Close,
            Pace::RunsOut => NoticeBucket::RunningOut,
        };
        NoticeState {
            resets_at: self.current.resets_at,
            fired: self.fired.clone(),
            previous,
            under: !self.notice_dormant && self.notice_under.unwrap_or(self.current.used > 0.9),
            primed: !self.notice_dormant,
            read: Some(self.current.read),
            anchor: self.current.resets_at.map(|at| (at + 500) / 1000),
            counts: [
                Milestone::UnderTenPercent,
                Milestone::HealthyToClose,
                Milestone::CloseToRunningOut,
            ]
            .into_iter()
            .filter_map(|m| {
                let count = self.occurrence(m);
                (count > 0).then_some((m, count))
            })
            .collect(),
        }
    }
    pub fn occurrence(&self, m: Milestone) -> u32 {
        self.counts
            .get(&m)
            .copied()
            .unwrap_or(u32::from(self.fired.contains(&m)))
    }
    fn rearm(&mut self, m: Milestone, at: u64) {
        let count = self.occurrence(m);
        if count > 0 {
            self.counts.insert(m, count);
            self.rearmed.insert(m, at);
        }
        self.fired.remove(&m);
        self.recovering.remove(&m);
    }
    pub(crate) fn take_notice_state(&mut self, state: &NoticeState) {
        if state.primed && state.resets_at == self.current.resets_at {
            for m in [
                Milestone::UnderTenPercent,
                Milestone::HealthyToClose,
                Milestone::CloseToRunningOut,
            ] {
                let theirs = state
                    .counts
                    .get(&m)
                    .copied()
                    .unwrap_or(u32::from(state.fired.contains(&m)));
                let ours = self.occurrence(m);
                if theirs > ours {
                    self.counts.insert(m, theirs);
                    self.rearmed.remove(&m);
                    if state.fired.contains(&m) {
                        self.fired.insert(m);
                    } else {
                        self.fired.remove(&m);
                    }
                } else if theirs == ours
                    && state.fired.contains(&m)
                    && !self.rearmed.contains_key(&m)
                {
                    self.fired.insert(m);
                }
            }
        }
    }
    pub(crate) fn clear_fired(&mut self) {
        self.fired.clear();
        self.counts.clear();
        self.rearmed.clear();
        self.recovering.clear();
    }
    pub(crate) fn mark_fired_at(&mut self, milestone: Milestone, at: u64) {
        if self.rearmed.get(&milestone).is_some_and(|r| *r >= at) {
            return;
        }
        let count = self.occurrence(milestone).max(1);
        self.counts.insert(milestone, count);
        self.fired.insert(milestone);
    }
    pub fn merge_fired(&mut self, other: &Self) {
        if self.current.resets_at != other.current.resets_at {
            return;
        }
        for m in [
            Milestone::UnderTenPercent,
            Milestone::HealthyToClose,
            Milestone::CloseToRunningOut,
        ] {
            let ours = self.occurrence(m);
            let theirs = other.occurrence(m);
            if theirs > ours {
                self.counts.insert(m, theirs);
                self.rearmed.remove(&m);
                if other.fired.contains(&m) {
                    self.fired.insert(m);
                } else {
                    self.fired.remove(&m);
                }
            }
            if theirs >= ours
                && let Some(at) = other.rearmed.get(&m)
                && self.rearmed.get(&m).is_none_or(|ours| at > ours)
            {
                self.rearmed.insert(m, *at);
                if !other.fired.contains(&m) {
                    self.fired.remove(&m);
                }
            }
            if theirs == ours && other.fired.contains(&m) && !self.rearmed.contains_key(&m) {
                self.fired.insert(m);
            }
        }
    }
    pub(crate) fn check_at(&self) -> Option<u64> {
        let reset = self.current.resets_at?;
        let mut due = reset;
        if let Some(candidate) = &self.candidate {
            due = due.min(candidate.read.saturating_add(MINUTE));
        }
        let window = &self.current;
        let stretch = self.lookback();
        if window.used < 0.9
            && self.projected()
            && !self.fired.contains(&Milestone::UnderTenPercent)
            && let Some(first) = self
                .samples
                .iter()
                .find(|s| s.at >= window.read.saturating_sub(stretch) && s.at < window.read)
        {
            let slope = (window.used - first.used) / (window.read - first.at) as f64;
            if slope > 0.0 {
                let crossing = window
                    .read
                    .saturating_add(((0.9 - window.used) / slope).ceil() as u64);
                if crossing > window.read && crossing < reset {
                    due = due.min(crossing);
                }
            }
        }
        Some(due)
    }

    pub fn runs_out(&self) -> bool {
        self.pace == Pace::RunsOut
    }
    pub fn projected(&self) -> bool {
        matches!(self.pace, Pace::Healthy | Pace::Close | Pace::RunsOut)
    }
}
