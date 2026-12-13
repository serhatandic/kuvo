//! A pin asked for, followed until it's known how it went: the box's answer, then, where it waits for
//! the main computer, the receipt of its operation.

use gpui::Task;
use kuvo_box::areas::{RailItem, RingPinOutcome, RingPinReceipt};

/// How a pin asked for stands, as far as it's known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinStands {
    /// Being asked for: no answer yet.
    Asking,
    /// Saved, and waiting for the main computer: it may still be taken, however long it's been.
    Waiting,
    /// Taken.
    Accepted,
    /// Not taken, for certain, and why, where the box said.
    Refused(Option<String>),
    /// Its answer, or its receipt, was lost: it may have been taken or not.
    Unknown,
}

pub(super) struct PinAsked {
    /// The ring (its rail key) and the row asked for (none: the box chooses).
    key: String,
    row: Option<String>,
    /// What its receipt is under, where it waits and the box named it.
    operation: Option<String>,
    pub(super) stands: PinStands,
    status: Option<u16>,
    pub(super) delayed: bool,
    /// Checks again after 30 seconds.
    pub(super) turning: Option<Task<()>>,
    /// Its receipt being read.
    pub(super) reading: Option<Task<()>>,
}

impl PinAsked {
    pub(super) fn new(key: String, row: Option<String>) -> PinAsked {
        PinAsked { key, row, operation: None, stands: PinStands::Asking, status: None, delayed: false, turning: None, reading: None }
    }

    /// The box answered, or never did. Only the box saying no is a refusal: where no answer came, or
    /// it failed on the way (5xx), it may have saved the pin first.
    pub(super) fn answered(&mut self, done: &kuvo_box::Result<RingPinOutcome>) {
        self.status = match done {
            Ok(RingPinOutcome::Changed(_)) => Some(409),
            Err(error) => error.status(),
            _ => None,
        };
        self.stands = match done {
            Ok(RingPinOutcome::Saved(_)) => PinStands::Accepted,
            Ok(RingPinOutcome::Pending { operation }) => {
                self.operation = operation.clone();
                PinStands::Waiting
            }
            Ok(RingPinOutcome::Changed(refusal)) => PinStands::Refused(Some(refusal.message.clone())),
            Err(error) => match error.refusal().filter(|refusal| (400..500).contains(&refusal.status)) {
                Some(refusal) => PinStands::Refused(Some(refusal.message.clone())),
                None => PinStands::Unknown,
            },
        };
    }

    pub(super) fn pending(&self) -> Option<(String, Option<String>)> {
        matches!(self.stands, PinStands::Asking | PinStands::Waiting).then(|| (self.key.clone(), self.row.clone()))
    }

    pub(super) fn notice(&self, key: &str) -> Option<(&'static str, String, bool)> {
        if self.key != key {
            return None;
        }
        let (words, tip, refused) = match &self.stands {
            PinStands::Waiting if self.delayed => ("Waiting for main computer", "Your change is saved here and is waiting for the main computer.".into(), false),
            PinStands::Unknown => ("Couldn't confirm the change", "The change may have been saved. Refresh to check.".into(), false),
            PinStands::Refused(why) => {
                let words = match self.status {
                    Some(409) => "Changed elsewhere. Try again.",
                    Some(404) => "Account no longer available",
                    _ => "Change not saved",
                };
                (words, why.clone().unwrap_or_else(|| "The main computer did not accept this change.".into()), true)
            }
            _ => return None,
        };
        Some((words, tip, refused))
    }

    /// The operation to read the receipt of, while it waits under one.
    pub(super) fn receipt_to_read(&self) -> Option<String> {
        self.operation.clone().filter(|_| self.stands == PinStands::Waiting)
    }

    /// What the receipt of `operation` said. An older pin's says nothing of this one; one that
    /// couldn't be read leaves it waiting, to be read again.
    pub(super) fn receipt_read(&mut self, operation: &str, read: kuvo_box::Result<RingPinReceipt>) {
        if self.receipt_to_read().as_deref() != Some(operation) {
            return;
        }
        self.stands = match read {
            Ok(RingPinReceipt::Pending) | Err(_) => return,
            Ok(RingPinReceipt::Accepted) => PinStands::Accepted,
            Ok(RingPinReceipt::Changed(why)) => {
                self.status = Some(409);
                PinStands::Refused(why)
            }
            Ok(RingPinReceipt::Refused(why)) => PinStands::Refused(why),
            Ok(RingPinReceipt::Unknown) => PinStands::Unknown,
        };
    }

    /// The limits were read. Where there's no receipt to tell how it went, their showing it is how
    /// it's known to be taken.
    pub(super) fn limits_read(&mut self, rail: &[RailItem]) {
        let no_receipt = self.stands == PinStands::Unknown || (self.stands == PinStands::Waiting && self.operation.is_none());
        if no_receipt && rail.iter().any(|item| item.key == self.key && item.pinned == self.row) {
            self.stands = PinStands::Accepted;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_box::{Error, Refusal};

    fn waiting(operation: Option<&str>) -> PinAsked {
        let mut asked = PinAsked::new("claude".into(), Some("claude#one".into()));
        asked.answered(&Ok(RingPinOutcome::Pending { operation: operation.map(str::to_owned) }));
        asked
    }

    /// An older pin's receipt, still being read when another was asked for, comes in after it.
    #[test]
    fn a_receipt_settles_only_its_own_pin_and_only_once() {
        let mut asked = waiting(Some("op_2"));
        asked.receipt_read("op_1", Ok(RingPinReceipt::Accepted));
        asked.receipt_read("op_1", Ok(RingPinReceipt::Refused(None)));
        asked.receipt_read("op_2", Ok(RingPinReceipt::Pending));
        asked.receipt_read("op_2", Err(Error::Unreachable("The connection closed.".into())));
        assert_eq!(asked.stands, PinStands::Waiting);
        asked.receipt_read("op_2", Ok(RingPinReceipt::Refused(None)));
        asked.receipt_read("op_2", Ok(RingPinReceipt::Accepted));
        assert_eq!(asked.stands, PinStands::Refused(None));
    }

    #[test]
    fn only_the_box_saying_no_is_a_refusal() {
        let after = |error: Error| {
            let mut asked = PinAsked::new("claude".into(), None);
            asked.answered(&Err(error));
            asked.stands
        };
        let said = |status: u16| Error::Refused(Refusal::from_answer(status, br#"{"message":"No."}"#));
        assert_eq!(after(said(404)), PinStands::Refused(Some("No.".into())));
        assert_eq!(after(said(503)), PinStands::Unknown);
        assert_eq!(after(Error::Unreachable("The connection closed.".into())), PinStands::Unknown);
        assert_eq!(after(Error::BadAnswer("Cut short.".into())), PinStands::Unknown);
    }

    /// The limits can show an older pin of the same row: one with a receipt waits for its own.
    #[test]
    fn the_limits_settle_only_a_pin_with_no_receipt() {
        let rail: Vec<RailItem> = vec![serde_json::from_str(r#"{"key":"claude","rows":["claude#one"],"ring":"claude#one","selected":"claude#one","pinned":"claude#one"}"#).unwrap()];
        let (mut named, mut unnamed) = (waiting(Some("op_1")), waiting(None));
        named.limits_read(&rail);
        unnamed.limits_read(&[]);
        assert_eq!((&named.stands, &unnamed.stands), (&PinStands::Waiting, &PinStands::Waiting));
        unnamed.limits_read(&rail);
        assert_eq!(unnamed.stands, PinStands::Accepted);
    }
}
