//! COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
//! Settings › Vault on the Mac that has them: bringing Kuvo 0.7's saved website sign-ins over from
//! its Keychain (docs/architecture/vault-08.md, "Bring 0.7's saved website sign-ins over"). A card
//! at the top of the page, drawn from `kuvo/box/rehome`'s `signIns`: the offer, the Keychain
//! explained before anything starts, its progress, what came over with Why for those that stayed,
//! a Deny said plainly, and put away for good. What's counted and why each stayed is the box's.

use std::time::Duration;

use gpui::Context;
use kuvo_box::settings_pages::BadgeTone;
use kuvo_box::vault::{ImportState, SignIns};

use super::rows::{Act, Block, Control, Push, Row};
use super::SettingsView;

/// The card's row key.
pub(super) const KEY: &str = "row-old-sign-ins";

/// How often a hand-over that's running is read again.
const AGAIN: Duration = Duration::from_millis(1500);

/// What the card's buttons do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OldSignIns {
    /// Bring Over… (Try Again…): the Keychain explained first, then started (`asked`).
    Start { asked: bool },
    /// Not Now, or Done: put away for good.
    Dismiss,
    /// Why some stayed, as a sheet.
    Why,
}

fn count(n: u64, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// The card, as the box says the hand-over stands.
pub(super) fn block(said: &SignIns) -> Block {
    let skipped = said.skipped.len() as u64;
    let row = match said.state {
        ImportState::Offered => {
            let line = match said.waiting {
                Some(waiting) => format!("Kuvo 0.7 kept {} in this Mac’s Keychain. Bring them into the Vault so you and your bots can use them again.", count(waiting, "website sign-in", "website sign-ins")),
                None => "Kuvo 0.7 kept website sign-ins in this Mac’s Keychain. Bring them into the Vault so you and your bots can use them again.".to_owned(),
            };
            Row::new(KEY, "Bring Over Your Saved Passwords", line, Control::Buttons(vec![Push::new("Not Now", Act::OldSignIns(OldSignIns::Dismiss)), Push::new("Bring Over…", Act::OldSignIns(OldSignIns::Start { asked: false }))]))
        }
        ImportState::Asking => {
            let busy = match (said.processed, said.total) {
                (Some(done), Some(total)) if total > 0 => format!("{done} of {total}…"),
                _ => "Waiting for macOS…".to_owned(),
            };
            Row::new(KEY, "Bringing Over Your Saved Passwords", "If macOS asks whether Kuvo may use your Keychain, choose Always Allow.", Control::Busy(busy))
        }
        ImportState::Done => {
            let title = match said.added {
                Some(added) => format!("Brought over {}", count(added, "sign-in", "sign-ins")),
                None => "Brought Over Your Saved Passwords".to_owned(),
            };
            let mut line = Vec::new();
            if let Some(kept) = said.kept.filter(|kept| *kept > 0) {
                line.push(format!("{} already in the Vault.", count(kept, "was", "were")));
            }
            if skipped > 0 {
                line.push(format!("{} skipped and stay in the Keychain, as they were.", count(skipped, "was", "were")));
            }
            if line.is_empty() && let Some(message) = &said.message {
                line.push(message.clone());
            }
            let mut buttons = Vec::new();
            if skipped > 0 {
                buttons.push(Push::new(format!("Why {skipped} Skipped…"), Act::OldSignIns(OldSignIns::Why)));
            }
            buttons.push(Push::new("Done", Act::OldSignIns(OldSignIns::Dismiss)));
            let mut row = Row::new(KEY, title, line.join(" "), Control::Buttons(buttons));
            row.badge = Some(("Done".into(), BadgeTone::Good));
            row
        }
        ImportState::Failed => {
            let line = if said.denied {
                "macOS didn’t allow Kuvo to read the Keychain (Deny was chosen). Nothing was moved; your 0.7 passwords are where they were.".to_owned()
            } else {
                said.message.clone().unwrap_or_else(|| "They couldn’t be brought over. Nothing was moved; your 0.7 passwords are where they were.".to_owned())
            };
            let mut row = Row::new(KEY, "Couldn’t Bring Them Over", line, Control::Buttons(vec![Push::new("Not Now", Act::OldSignIns(OldSignIns::Dismiss)), Push::new("Try Again…", Act::OldSignIns(OldSignIns::Start { asked: false }))])).warning(true);
            row.badge = Some(("Not Done".into(), BadgeTone::Warning));
            row
        }
    };
    Block::Group("From Kuvo 0.7".into(), String::new(), vec![row])
}

impl SettingsView {
    /// Whether the card belongs here: the Vault of the computer this app runs on (only its own
    /// app is offered the hand-over).
    pub(super) fn old_sign_ins_here(&self) -> bool {
        self.client.as_ref().is_some_and(kuvo_box::BoxClient::here) && self.shown_computer().is_none_or(|computer| computer.here)
    }

    /// Reads where the hand-over stands (nothing where there's nothing to bring over).
    pub(super) fn read_old_sign_ins(&mut self, cx: &mut Context<Self>) {
        if !self.old_sign_ins_here() {
            self.old_sign_ins = None;
            return;
        }
        self.run("old-sign-ins", |client| client.sign_ins_import(), |this, read, cx| this.take_old_sign_ins(read, false, cx), cx);
    }

    fn take_old_sign_ins(&mut self, read: kuvo_box::Result<Option<SignIns>>, started: bool, cx: &mut Context<Self>) {
        let was_running = self.old_sign_ins.as_ref().is_some_and(|said| said.state == ImportState::Asking);
        let said = match read {
            Ok(said) => said,
            // A start refused says why; a read that failed keeps what was known (a run is read
            // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
            // again). One never read isn't offered: an older box, or not this Mac's.
            Err(error) => {
                if started {
                    self.problem = Some(kuvo_box::accounts::said(&error).into());
                }
                self.old_sign_ins.clone()
            }
        };
        let running = said.as_ref().is_some_and(|said| said.state == ImportState::Asking);
        self.old_sign_ins = said;
        // Done: the vault is read again, with what came over.
        if was_running && !running {
            self.read_page("vault", cx);
        }
        if running && self.live {
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AGAIN).await;
                this.update(cx, |this, cx| this.read_old_sign_ins(cx)).ok();
            });
            self.tasks.insert("old-sign-ins-again".into(), task);
        }
        self.rebuild(cx);
    }

    pub(super) fn old_sign_ins_act(&mut self, act: OldSignIns, cx: &mut Context<Self>) {
        match act {
            // macOS's question is explained before anything starts.
            OldSignIns::Start { asked: false } => {
                self.ask(
                    "Bring over Kuvo 0.7’s saved passwords?".into(),
                    "macOS will ask whether Kuvo may read them from your Keychain: choose Always Allow, and type your Mac’s password if it asks. Each one is checked in the Vault before it’s counted; any that can’t be stay in the Keychain, as they are.".into(),
                    "Continue".into(),
                    Act::OldSignIns(OldSignIns::Start { asked: true }),
                );
                if let Some(confirm) = self.confirm.as_mut() {
                    confirm.calm = true;
                }
            }
            OldSignIns::Start { asked: true } => {
                self.run("old-sign-ins-start", |client| client.start_sign_ins_import(), |this, read, cx| this.take_old_sign_ins(read, true, cx), cx);
            }
            OldSignIns::Dismiss => {
                self.old_sign_ins = None;
                self.run("old-sign-ins-dismiss", |client| client.dismiss_sign_ins_import(true), |this, done, cx| {
                    if let Err(error) = done {
                        this.problem = Some(kuvo_box::accounts::said(&error).into());
                        this.read_old_sign_ins(cx);
                    }
                }, cx);
            }
            OldSignIns::Why => {
                self.why_skipped = true;
                self.focus_confirm = true;
            }
        }
        cx.notify();
    }

    /// Reads where the hand-over stands again (tests and shots; the app does as it runs).
    pub fn refresh_old_sign_ins(&mut self, cx: &mut Context<Self>) {
        self.read_old_sign_ins(cx);
    }

    /// The hand-over as the card draws it (for tests and shots).
    pub fn old_sign_ins(&self) -> Option<&SignIns> {
        self.old_sign_ins.as_ref()
    }

    /// Why some stayed is open (for tests and shots).
    pub fn why_skipped_open(&self) -> bool {
        self.why_skipped
    }
}
