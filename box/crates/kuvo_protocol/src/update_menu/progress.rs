//! The last step seen on one computer for one release. A connection or request may
//! end many times during that release. Only display facts live here, never the
//! connection's feature negotiation, a permission, or an offer to retry.
use super::{Looked, Mark, Read, Receipt, Status, Updater, short};

/// How long a prepared computer can be quiet while changing releases (milliseconds).
/// Also used by the box when deciding how to describe its last copy.
pub const SWITCH_GRACE: i64 = 10 * 60_000;

/// A single interruption, shared by the card, sidebar, Settings and conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Switch {
    until: f64,
}

impl Switch {
    fn starting(now: f64) -> Self {
        Self { until: now + SWITCH_GRACE as f64 }
    }

    pub fn until(self) -> f64 {
        self.until
    }

    pub fn updating(self, now: f64) -> bool {
        now < self.until
    }
}

/// A listing can report preparation and failure. Only the running computer
/// itself can confirm success. Older computers may name no step at all.
#[derive(Default)]
pub struct ListedStep<'a> {
    pub name: &'a str,
    pub target: &'a str,
    /// Keep a completed row in place while other computers are still switching.
    pub active: bool,
    pub current: Option<&'a str>,
    pub phase: Option<&'a str>,
    pub fill: Option<f32>,
    pub failure: Option<&'a str>,
    pub rolled_back: bool,
}

impl ListedStep<'_> {
    fn status(&self, now: f64) -> Option<Status> {
        let version = self.current?;
        if self.failure == Some(super::DIFFERENT_BUILD) && version == self.target {
            return Some(Status::different_build(version));
        }
        if !matches!(self.phase, Some("ready" | "switching" | "getting-ready")) && self.failure.is_none() {
            return None;
        }
        let updater = Updater {
            release: Some(self.target),
            step: self.phase,
            fill: self.fill,
            problem: self.failure,
            went_back: self.rolled_back,
            ..Default::default()
        };
        let status = updater.status(self.name, version, now);
        (status.mark != Mark::Behind).then_some(status)
    }
}

/// What the open conversation has heard through its own follow.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum ConversationCopy {
    #[default]
    None,
    Waiting,
    Updating,
}

#[derive(Default)]
pub struct Progress {
    last: Option<Status>,
    fill: Option<f32>,
    gap: Option<Switch>,
    /// The version answered before the page. The page inherits the same deadline.
    page: Option<Switch>,
}

impl Progress {
    /// A missing release summary retires its steps, not the interruption of a saved page.
    pub fn forget_release(&mut self) {
        *self = Self { gap: self.interruption(), ..Self::default() };
    }

    pub fn release(&self) -> Option<&str> {
        self.last.as_ref()?.release.as_deref()
    }

    /// During startup an older server may answer before it can report a release.
    /// A real check result, failed update, rollback or changed version is conclusive.
    fn incomplete(&self, reply: &Receipt, status: &Status) -> bool {
        let Some(last) = &self.last else { return false };
        if reply.starting_release.is_some() || reply.rolled_back_to.is_some() || reply.release_problem.is_some() {
            return false;
        }
        reply.running_release.is_none()
            || status.mark == Mark::Behind
                && last.runs == reply.running_release
                && matches!(reply.looked(), None | Some(Looked::Checking))
                && reply.release_target.as_ref().is_none_or(|_| last.release == reply.release_target)
    }

    fn advance(&mut self, status: Status, fill: Option<f32>) {
        use Mark::*;
        if let Some(last) = &self.last
            && last.release == status.release
            && match (last.mark, status.mark) {
                (Switching, Prepared | Preparing) | (Prepared, Preparing) => true,
                (Preparing, Preparing) => self.fill > fill,
                _ => false,
            }
        {
            return;
        }
        self.fill = fill;
        self.last = Some(status);
    }

    /// A request in flight isn't a step. A transport coming back isn't a new
    /// transcript either. Neither event can start the grace period over.
    pub fn observe(
        &mut self,
        read: Option<(&Read, Status)>,
        listed: ListedStep<'_>,
        copy: ConversationCopy,
        quiet: bool,
        now: f64,
    ) {
        use Mark::*;
        let mut lost = quiet || copy != ConversationCopy::None;
        if copy == ConversationCopy::None {
            self.page = None;
        }
        match read {
            Some((Read::Answer(reply), mut status)) if !self.incomplete(reply, &status) => {
                if let Some(starting) = &reply.starting_release {
                    status.release = Some(starting.clone());
                    if let Some(last) = &self.last
                        && last.release == status.release
                        && let Some(version) = &last.runs
                    {
                        status.runs = Some(version.clone());
                        status.label = format!("{} · Switching…", short(version));
                    }
                }
                match status.mark {
                    Preparing | Prepared | Switching => {
                        self.advance(status, reply.release_fill);
                        // A repeat of the pre-switch step is no evidence the switch ended.
                        if self.interruption().is_some() {
                            return;
                        }
                    }
                    Current if copy == ConversationCopy::Updating
                        || copy == ConversationCopy::Waiting && self.interruption().is_some() => {
                        // The new version answered before the conversation. Its row
                        // is current, the saved page still has the same interruption.
                        let deadline = self.interruption().unwrap_or_else(|| Switch::starting(now));
                        *self = Self { last: Some(status), page: Some(deadline), ..Self::default() };
                        return;
                    }
                    _ => {
                        *self = Self::default();
                        if status.mark == Failed || listed.active && matches!(status.mark, Current | Behind) {
                            self.last = Some(status);
                        }
                        return;
                    }
                }
                lost = copy != ConversationCopy::None;
            }
            Some((Read::Asleep, _)) => {
                *self = Self::default();
                return;
            }
            other => {
                if !listed.active && self.page.is_none() && self.last.as_ref().is_some_and(|s| matches!(s.mark, Current | Behind)) {
                    *self = Self::default();
                }
                if listed.phase == Some("off") {
                    // The listing computer can have observed the drop before this app.
                    self.page = None;
                    if self.last.is_some() && self.gap.is_none_or(|gap| gap.updating(now)) {
                        self.gap = Some(Switch { until: now });
                    }
                    return;
                }
                if other.is_none() && listed.phase == Some("done") && copy == ConversationCopy::None {
                    *self = Self::default();
                    return;
                }
                if let Some(status) = listed.status(now) {
                    if status.mark == Failed {
                        *self = Self { last: Some(status), ..Self::default() };
                        return;
                    }
                    if self.last.as_ref().is_none_or(|s| {
                        s.mark == Behind || s.release.as_deref() == Some(listed.target) && s.mark != Failed
                    }) {
                        self.advance(status, listed.fill);
                    }
                }
                // A partial reply is neither a new step nor proof of a dropped connection.
                lost |= matches!(other, Some((Read::Timeout | Read::Offline, _)));
                if !lost {
                    // No direct answer yet (or the card was closed).
                    if self.last.is_none() && other.is_none() {
                        self.gap = None;
                    }
                    return;
                }
            }
        }

        if !lost {
            self.gap = None;
        } else if self.last.is_some() || copy == ConversationCopy::Updating || matches!(listed.phase, Some("ready" | "switching")) {
            self.gap.get_or_insert_with(|| self.page.unwrap_or_else(|| Switch::starting(now)));
            if let Some(status) = &mut self.last
                && status.mark == Prepared
            {
                status.mark = Switching;
                if let Some(version) = &status.runs {
                    status.label = format!("{} · Switching…", short(version));
                }
            }
        }
    }

    /// A quiet computer that was ready or switching. Keep its original deadline
    /// even after it passes, until a real reply or removal ends the interruption.
    pub fn interruption(&self) -> Option<Switch> {
        self.page.or_else(|| self.gap.filter(|_| self.last.as_ref().is_none_or(|s| s.mark == Mark::Switching)))
    }

    pub fn showing(&self, name: &str, now: f64) -> Option<Status> {
        let mut status = self.last.clone()?;
        if let Some(gap) = self.gap {
            if !gap.updating(now) {
                let mut away = Status::offline(name);
                if status.mark == Mark::Current {
                    away.label = format!("{} · {}", status.label, away.label);
                } else if let Some(version) = &status.runs {
                    away.label = format!("{} · {}", short(version), away.label);
                }
                return Some(away);
            }
            if status.mark == Mark::Switching {
                status.detail = Status::offline(name).detail;
            }
        }
        Some(status)
    }
}
