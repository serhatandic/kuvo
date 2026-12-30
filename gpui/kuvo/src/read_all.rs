//! Mark Everything as Read, from the sidebar: every conversation on each of your computers that answers
//! (the Chats header's •••), or one project's (its own •••, Mark Project as Read). Each computer's
//! box marks its own read (`POST kuvo/sessions/read`, PROTOCOL.md "Session lists") and its lists
//! say so. A computer that didn't do it is said
//! in the sidebar's line for what didn't happen: its box's words, or that it didn't answer. One that
//! sleeps is never woken for it: this computer's box counts it at once and takes it along the next
//! time that one is awake (one that can't leaves it unread, and nothing is asked).

use gpui::Context;
use kuvo_box::BoxClient;

use crate::workspace::Workspace;

/// A computer asked to mark its conversations read: what it's called, its box where it can be
/// reached now, and the project's folder there where only that project's are.
#[derive(Clone)]
pub(crate) struct Asked {
    peer: Option<String>,
    name: String,
    client: Option<BoxClient>,
    project: Option<String>,
    /// It sleeps: `client` is this computer's box, which keeps it for that one.
    later: bool,
}


impl Workspace {
    /// Mark Everything as Read: this computer and each of your others that isn't away marks all of its own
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
        let mut asked = vec![Asked { peer: None, name: self.box_name().to_string(), client: Some(self.client().clone()), project: None, later: false }];
        for (key, name, away, listed, asks) in elsewhere {
            // (Away, not connected or not reached from here, and nothing of it in the lists:
            // nothing to say.)
            if !listed && !asks {
                continue;
            }
            let there = self.client().peer(&key);
            let asleep = there.as_ref().is_some_and(BoxClient::asleep);
            if asleep {
                asked.extend(self.keeps_reads().then(|| Asked { peer: Some(key), name, client: Some(self.client().clone()), project: None, later: true }));
                continue;
            }
            let client = there.filter(|_| !away);
            if client.is_none() && !listed {
                continue;
            }
            asked.push(Asked { peer: Some(key), name, client, project: None, later: false });
        }
        self.ask_to_read(asked, cx);
    }

    /// Mark Project as Read in a project's menu: its computer marks only that project's conversations read.
    pub fn mark_project_read(&mut self, key: &str, cx: &mut Context<Self>) {
        let on = self.listing().project(key).and_then(|project| project.on.clone());
        let name = on.as_ref().map_or_else(|| self.box_name().to_string(), |on| on.name.clone());
        let (peer, folder) = match kuvo_box::sessions::project_elsewhere(key) {
            Some((peer, folder)) => (Some(peer.to_owned()), folder),
            None => (None, key),
        };
        let there = self.project_box(key).map(|(client, _)| client);
        let later = there.as_ref().is_some_and(BoxClient::asleep);
        if later && !self.keeps_reads() {
            return;
        }
        // (Away, it isn't asked: it didn't answer.)
        let client = if later { Some(self.client().clone()) } else { there.filter(|_| !on.as_ref().is_some_and(|on| on.away)) };
        self.ask_to_read(vec![Asked { peer, name, client, project: Some(folder.to_owned()), later }], cx);
    }

    /// This computer's box keeps what's read of one that sleeps.
    pub(crate) fn keeps_reads(&self) -> bool {
        self.client().advertises(kuvo_box::session_actions::READ_MARKS)
    }

    /// Reconnect by key, preserving the original scope even if the list changed.
    pub(crate) fn retry_read(&mut self, mut failed: Vec<Asked>, cx: &mut Context<Self>) {
        for ask in &mut failed {
            let there = ask.peer.as_ref().and_then(|key| self.client().peer(key));
            ask.later = there.as_ref().is_some_and(BoxClient::asleep);
            ask.client = match &ask.peer {
                Some(_) if ask.later => self.keeps_reads().then(|| self.client().clone()),
                Some(_) => there,
                None => Some(self.client().clone()),
            };
        }
        self.ask_to_read(failed, cx);
    }

    /// Asks each computer to mark its conversations read; what any didn't do is said in the
    /// sidebar, all at once, and the lists follow what the boxes say.
    fn ask_to_read(&mut self, asked: Vec<Asked>, cx: &mut Context<Self>) {
        self.session_menu_mut().action_error = None;
        cx.notify();
        let read = move || asked.into_iter()
            .filter_map(|ask| Self::read_on(&ask).map(|why| (why, ask)))
            .unzip::<_, _, Vec<_>, Vec<_>>();
        let done = |this: &mut Self, (unread, failed): (Vec<String>, Vec<Asked>), cx: &mut Context<Self>| {
            if !unread.is_empty() {
                this.session_menu_mut().action_error = Some(crate::session_menu::ActionError {
                    words: unread.join(" "), failed_reads: failed,
                });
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

    /// What one computer didn't do, in its own words for a refusal.
    fn read_on(asked: &Asked) -> Option<String> {
        let Some(client) = &asked.client else { return Some(format!("{} didn’t answer.", asked.name)) };
        let project = asked.project.as_deref();
        match asked.peer.as_deref().filter(|_| asked.later) {
            Some(on) => client.read_all_later(on, project),
            None => client.read_all(project).map(|_| ()),
        }
        .err().map(|error| Self::read_error(&asked.name, error))
    }

    fn read_error(name: &str, error: kuvo_box::Error) -> String {
        match error {
            kuvo_box::Error::NeedsUpdating { .. } => format!("{name} needs a newer version of Kuvo to mark conversations as read. It catches up by itself."),
            kuvo_box::Error::Refused(refusal) if !refusal.older_box && refusal.has_words() => refusal.message,
            kuvo_box::Error::Refused(_) | kuvo_box::Error::BadAnswer(_) | kuvo_box::Error::Unreadable => format!("{name} couldn’t mark its conversations as read. Try again in a moment."),
            _ => format!("{name} didn’t answer."),
        }
    }
}
