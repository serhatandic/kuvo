//! Mark All as Read, from the sidebar: every conversation on each of your computers that answers
//! (the Projects header's •••), or one project's (its own •••, Mark as Read). Each computer's
//! box marks its own read (`POST kuvo/sessions/read`, PROTOCOL.md "Session lists") and its lists
//! say so; older computers also confirm each read directly. A computer that didn't do it is said
//! in the sidebar's line for what didn't happen: its box's words, or that it didn't answer.

use gpui::Context;
use kuvo_box::BoxClient;

use crate::workspace::Workspace;

/// A computer asked to mark its conversations read: what it's called, its box where it can be
/// reached now, and the project's folder there where only that project's are.
struct Asked {
    name: String,
    computer: Option<String>,
    client: Option<BoxClient>,
    project: Option<String>,
}

struct ReadOn {
    computer: Option<String>,
    confirmed: Vec<kuvo_box::session_actions::ReadMark>,
    warning: Option<String>,
}

impl Workspace {
    /// Mark All as Read: this computer and each of your others that isn't away marks all of its own
    /// read, whatever the lists show of it (a computer with only group chats, or one whose rows are
    /// still to come, has unread of its own too). Its box says what it marked: none is guessed
    /// from rows here. One away whose rows the lists show is said not to have answered.
    pub(crate) fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        let listing = self.listing();
        // (Each other computer once: from your computers, then the lists' rows and those still to
        // come; whether it's away, as either says it. `asks`: one known only from your computers
        // is asked where it's connected; else, with nothing of it listed, nothing's said of it.)
        let mut elsewhere: Vec<(String, String, bool, bool, bool)> = Vec::new();
        let mut add = |key: &str, name: &str, away: bool, listed: bool, asks: bool| match elsewhere.iter_mut().find(|(seen, ..)| seen == key) {
            Some((_, _, was_away, was_listed, was_asking)) => {
                *was_away |= away;
                *was_listed |= listed;
                *was_asking |= asks;
            }
            None => elsewhere.push((key.to_owned(), name.to_owned(), away, listed, asks)),
        };
        if let crate::areas::Reading::Ready(computers) = self.computers() {
            for computer in computers.iter().filter(|computer| !computer.here && !computer.key.is_empty()) {
                add(&computer.key, &computer.name, computer.reach == "away", false, computer.reach == "connected");
            }
        }
        for on in listing.sessions().values().filter_map(|facts| facts.on.as_ref()) {
            add(&on.id, &on.name, on.away, true, true);
        }
        for pending in listing.pending_computers() {
            add(&pending.id, &pending.name, false, true, true);
        }
        elsewhere.sort_by(|a, b| a.1.cmp(&b.1));
        let mut asked = vec![Asked { name: self.box_name().to_string(), computer: None, client: Some(self.client().clone()), project: None }];
        for (key, name, away, listed, asks) in elsewhere {
            // (Away, not connected or not reached from here, and nothing of it in the lists:
            // nothing to say.)
            if !listed && !asks {
                continue;
            }
            let client = (!away).then(|| self.client().peer(&key)).flatten();
            if client.is_none() && !listed {
                continue;
            }
            asked.push(Asked { name, computer: Some(key), client, project: None });
        }
        self.ask_to_read(asked, cx);
    }

    /// Mark as Read in a project's menu: its computer marks only that project's conversations read.
    pub fn mark_project_read(&mut self, key: &str, cx: &mut Context<Self>) {
        let on = self.listing().project(key).and_then(|project| project.on.clone());
        let name = on.as_ref().map_or_else(|| self.box_name().to_string(), |on| on.name.clone());
        let folder = kuvo_box::sessions::project_elsewhere(key).map_or(key, |(_, folder)| folder).to_owned();
        // (Away, it isn't asked: it didn't answer.)
        let client = self.project_box(key).filter(|_| !on.as_ref().is_some_and(|on| on.away)).map(|(client, _)| client);
        self.ask_to_read(vec![Asked { name, computer: on.map(|on| on.id), client, project: Some(folder) }], cx);
    }

    /// Asks each computer to mark its conversations read; what any didn't do is said in the
    /// sidebar, all at once, and the lists follow what the boxes say.
    fn ask_to_read(&mut self, asked: Vec<Asked>, cx: &mut Context<Self>) {
        self.session_menu_mut().action_error = None;
        cx.notify();
        let read = move || asked.into_iter().map(Self::read_on).collect::<Vec<ReadOn>>();
        let done = |this: &mut Self, answers: Vec<ReadOn>, cx: &mut Context<Self>| {
            let mut unread = Vec::new();
            for answer in answers {
                for mark in answer.confirmed {
                    this.confirm_read(answer.computer.clone(), mark.session, mark.unread, cx);
                }
                unread.extend(answer.warning);
            }
            if !unread.is_empty() {
                this.session_menu_mut().action_error = Some(unread.join(" "));
            }
            this.refresh_list_after_action(cx);
            cx.notify();
        };
        if !self.live() {
            let unread = read();
            done(self, unread, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let unread = cx.background_executor().spawn(async move { read() }).await;
            this.update(cx, |this, cx| done(this, unread, cx)).ok();
        })
        .detach();
    }

    /// One computer's read confirmations and any warning, with its own words for a refusal.
    fn read_on(asked: Asked) -> ReadOn {
        let mut answer = ReadOn { computer: asked.computer, confirmed: Vec::new(), warning: None };
        let result = match asked.client {
            Some(client) => client.read_all(asked.project.as_deref()),
            None => {
                answer.warning = Some(format!("{} didn’t answer.", asked.name));
                return answer;
            }
        };
        answer.warning = match result {
            Ok(Some(read)) => {
                answer.confirmed = read.confirmed;
                read.incomplete.map(|error| Self::read_error(&asked.name, error))
            }
            // (A box from before it read one project alone: asked nothing, as it would mark all.)
            Ok(None) => Some(format!("{} can’t mark one project as read until it’s updated.", asked.name)),
            Err(error) => Some(Self::read_error(&asked.name, error)),
        };
        answer
    }

    fn read_error(name: &str, error: kuvo_box::Error) -> String {
        match error {
            kuvo_box::Error::NeedsUpdating { .. } => format!("{name} needs a newer Kuvo Code to mark conversations as read. It catches up by itself."),
            kuvo_box::Error::Refused(refusal) if !refusal.older_box && refusal.has_words() => refusal.message,
            kuvo_box::Error::Refused(_) | kuvo_box::Error::BadAnswer(_) => format!("{name} couldn’t mark its conversations as read. Try again in a moment."),
            _ => format!("{name} didn’t answer."),
        }
    }
}
