//! Add a Computer with a setup code: the main computer mints a short-lived, single-use code for a
//! server with no app (`POST kuvo/computers/add/code`). The page shows the code and the one-line
//! install command (the server reads the code from stdin at its prompt, never as an argument), how
//! long the code lasts, and when the server joins.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Styled, Task, div};
use kuvo_box::accounts::said;
use kuvo_box::areas::SetupCode;
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, Notice, StyledType, Tone as NoticeTone, TypeSize,
    button::{Button, ButtonSize},
    code_block::CodeBlock,
    small::spinner,
    theme::space,
};

use super::{AddWay, ComputersEvent, ComputersView, Shown};
use crate::areas::Reading;

/// The one-line install command shown for a server with no app. The setup code is typed at the
/// installer's prompt (read from stdin by the box, never passed as an argument), so it is never
/// part of this command.
pub(super) const INSTALL_COMMAND: &str = "curl -fsSL https://kuvo.run/install.sh | sh -s -- --server";

/// Add a Computer's setup code state, kept while the page shows.
pub(super) struct Code {
    /// The code the box made, as last asked; `Failed` keeps the box's words.
    made: Reading<SetupCode>,
    /// Which ask the answer belongs to (an earlier ask's answer is dropped).
    asked: u64,
    /// The keys listed when the code was made; a new one appearing while the code is live is the
    /// server that joined.
    known: Option<HashSet<String>>,
    /// The server that joined while this code was live: its key and name.
    joined: Option<(String, String)>,
    /// The ask under way (the live app's task).
    asking: Option<Task<()>>,
    /// Redraws the countdown every second while the code is live (the live app).
    tick: Option<Task<()>>,
}

impl Code {
    pub(super) fn new() -> Code {
        Code {
            made: Reading::NotYet,
            asked: 0,
            known: None,
            joined: None,
            asking: None,
            tick: None,
        }
    }

    pub(super) fn joined(&self) -> bool {
        self.joined.is_some()
    }
}

/// How the code stands, as the page draws it.
enum Drawn {
    Minting,
    Refused(String),
    Expired,
    Waiting { code: String, left: String },
    Joined { key: String, name: String },
}

fn left(expires: f64, now: f64) -> Option<String> {
    let seconds = ((expires - now) / 1000.).ceil();
    (seconds > 0.).then(|| {
        let seconds = seconds as u64;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    })
}

impl ComputersView {
    fn now_ms(&self) -> f64 {
        if self.live {
            crate::time::now_ms()
        } else {
            self.now.unwrap_or_else(crate::time::now_ms)
        }
    }

    fn listed_keys(&self) -> Option<HashSet<String>> {
        match &self.computers {
            Reading::Ready(computers) => Some(computers.iter().map(|computer| computer.key.clone()).collect()),
            _ => None,
        }
    }

    /// Whether Add a Computer shows its form (not the choice between your own computer and one
    /// from Kuvo).
    fn add_form_shown(&self, cx: &App) -> bool {
        let ways = self.account.as_ref().is_some_and(|account| account.read(cx).supported) && !self.connecting;
        !ways
    }

    /// Add a Computer opened with the setup-code way: a code already live is kept; else the main
    /// computer is asked for a new one only when none was made yet. A finished code's screen
    /// (joined, expired or refused) stays while the page shows, as Add updates arrive.
    pub(super) fn open_setup_code(&mut self, cx: &mut Context<Self>) {
        if self.add_way != AddWay::Code || !self.add_form_shown(cx) {
            return;
        }
        if !matches!(&self.adding, Reading::Ready(adding) if adding.can) {
            return;
        }
        if self.setup_code.joined.is_some() {
            return;
        }
        let live = matches!(&self.setup_code.made, Reading::Ready(made) if left(made.expires, self.now_ms()).is_some());
        if live {
            self.start_code_tick(cx);
            return;
        }
        if matches!(&self.setup_code.made, Reading::NotYet) && self.setup_code.asking.is_none() {
            self.mint_setup_code(cx);
        }
    }

    /// Opening Add afresh after a joined, expired or refused code starts over with a new code;
    /// add/events updates while the page shows don't call this.
    pub(super) fn restart_finished_setup_code(&mut self) {
        let finished = self.setup_code.joined.is_some()
            || match &self.setup_code.made {
                Reading::Ready(made) => left(made.expires, self.now_ms()).is_none(),
                Reading::Failed(_) => true,
                Reading::NotYet => false,
            };
        if finished {
            self.setup_code.asked += 1;
            self.setup_code.made = Reading::NotYet;
            self.setup_code.known = None;
            self.setup_code.joined = None;
            self.setup_code.asking = None;
            self.setup_code.tick = None;
        }
    }

    /// Asks the main computer for a fresh setup code.
    pub(super) fn mint_setup_code(&mut self, cx: &mut Context<Self>) {
        self.setup_code.asked += 1;
        let asked = self.setup_code.asked;
        let known = self.listed_keys();
        self.setup_code.made = Reading::NotYet;
        self.setup_code.known = known;
        self.setup_code.joined = None;
        self.setup_code.asking = None;
        self.setup_code.tick = None;
        let client = self.client.clone();
        let then = move |this: &mut ComputersView, done: kuvo_box::Result<SetupCode>, cx: &mut Context<ComputersView>| {
            if this.setup_code.asked != asked {
                return;
            }
            this.setup_code.asking = None;
            match done {
                Ok(made) => {
                    this.setup_code.made = Reading::Ready(made);
                    if this.setup_code.known.is_none() {
                        let known = this.listed_keys();
                        this.setup_code.known = known;
                    }
                    this.start_code_tick(cx);
                }
                Err(error) => this.setup_code.made = Reading::Failed(said(&error)),
            }
            this.rebuild(cx);
        };
        if !self.live {
            let done = client.add_setup_code();
            then(self, done, cx);
            return;
        }
        self.setup_code.asking = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { client.add_setup_code() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
        self.rebuild(cx);
    }

    /// Redraws the countdown every second while the code is live.
    fn start_code_tick(&mut self, cx: &mut Context<Self>) {
        if !self.live || self.setup_code.tick.is_some() || self.setup_code.joined.is_some() {
            return;
        }
        let Reading::Ready(made) = &self.setup_code.made else { return };
        let expires = made.expires;
        self.setup_code.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let going = this
                    .update(cx, |this, cx| {
                        let active = this.shown == Shown::Add && this.add_way == AddWay::Code && this.setup_code.joined.is_none();
                        if active {
                            this.rebuild(cx);
                        }
                        active && this.now_ms() < expires
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    /// A new way picked beside SSH; switching to Setup Code keeps a live code or asks for one.
    pub(super) fn show_add_way(&mut self, way: AddWay, cx: &mut Context<Self>) {
        if self.add_way == way {
            return;
        }
        self.add_way = way;
        self.add_problem = None;
        if way == AddWay::Code {
            self.open_setup_code(cx);
        } else {
            self.setup_code.tick = None;
        }
        self.rebuild(cx);
    }

    /// Add a Computer left: the countdown stops; a code made still works on the server.
    pub(super) fn close_setup_code(&mut self) {
        self.setup_code.tick = None;
    }

    /// The computers list changed: a new computer appearing while a code is live is the server
    /// that joined.
    pub(super) fn note_setup_code_joined(&mut self) {
        let Reading::Ready(computers) = &self.computers else { return };
        let Reading::Ready(made) = &self.setup_code.made else { return };
        if self.setup_code.joined.is_some() {
            return;
        }
        let expires = made.expires;
        let Some(known) = self.setup_code.known.clone() else {
            let known = computers.iter().map(|computer| computer.key.clone()).collect();
            self.setup_code.known = Some(known);
            return;
        };
        if expires <= self.now_ms() {
            return;
        }
        let found = computers
            .iter()
            .find(|computer| !computer.here && !known.contains(&computer.key))
            .map(|computer| (computer.key.clone(), computer.name.clone()));
        if let Some((key, name)) = found {
            self.setup_code.joined = Some((key, name));
            self.setup_code.tick = None;
        }
    }

    fn setup_code_drawn(&self) -> Drawn {
        if let Some((key, name)) = &self.setup_code.joined {
            return Drawn::Joined { key: key.clone(), name: name.clone() };
        }
        match &self.setup_code.made {
            Reading::NotYet => Drawn::Minting,
            Reading::Failed(why) => Drawn::Refused(why.clone()),
            Reading::Ready(made) => match left(made.expires, self.now_ms()) {
                Some(left) => Drawn::Waiting { code: made.code.clone(), left },
                None => Drawn::Expired,
            },
        }
    }

    /// Add a Computer's setup-code way: the code and command, its expiry, and the server joining.
    pub(super) fn setup_code_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if matches!(&self.adding, Reading::Ready(adding) if !adding.can) {
            return div().debug_selector(|| "add-code-cannot".into()).into_any_element();
        }
        let c = cx.theme().colors.clone();
        let body: AnyElement = match self.setup_code_drawn() {
            Drawn::Minting => Notice::inline("setup-code-loading", NoticeTone::Info, "Making a setup code…")
                .leading(spinner("setup-code-loading-spin", IconSize::Nav, c.text_muted))
                .callout()
                .into_any_element(),
            Drawn::Refused(why) => Notice::inline("setup-code-error", NoticeTone::Warning, "Couldn’t make a setup code")
                .detail(why)
                .callout()
                .action("Try Again", cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.mint_setup_code(cx)))
                .into_any_element(),
            Drawn::Expired => Notice::inline("setup-code-expired", NoticeTone::Warning, "This setup code has expired")
                .detail("Make a new one to add the server.")
                .callout()
                .trailing(div().debug_selector(|| "setup-code-again".into()).child(Button::new("setup-code-again-button", "Generate New Code").primary().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.mint_setup_code(cx)))))
                .into_any_element(),
            Drawn::Waiting { code, left } => div()
                .debug_selector(|| "setup-code-ready".into())
                .flex()
                .flex_col()
                .gap(space::S3)
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Run this on the server, then paste the setup code when it asks."))
                .child(CodeBlock::new("setup-code-command", INSTALL_COMMAND).language("Terminal").wrap(true))
                .child(CodeBlock::new("setup-code-value", code).language("Setup code").wrap(true))
                .child(Notice::inline("setup-code-status", NoticeTone::Info, "Waiting for a server to use this code…").detail(format!("Expires in {left}")).leading(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon)))
                .into_any_element(),
            Drawn::Joined { key, name } => {
                let place = format!("computer:{key}");
                let label = format!("Show {name}");
                Notice::inline("setup-code-joined", NoticeTone::Success, format!("{name} joined"))
                    .detail("It’s one of your computers now.")
                    .callout()
                    .trailing(div().debug_selector(|| "add-code-show".into()).child(Button::new("add-code-show-button", label).primary().size(ButtonSize::Small).on_click(cx.listener(move |_, _, _, cx| cx.emit(ComputersEvent::Select(Some(place.clone())))))))
                    .into_any_element()
            }
        };
        div().debug_selector(|| "add-code".into()).flex().flex_col().gap(space::S3).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::left;

    #[test]
    fn the_time_left_reads_in_minutes_and_seconds() {
        assert_eq!(left(1_000_000. + 872_000., 1_000_000.).as_deref(), Some("14:32"));
        assert_eq!(left(1_000_000. + 500., 1_000_000.).as_deref(), Some("0:01"));
        assert_eq!(left(1_000_000., 1_000_000.), None);
    }
}
