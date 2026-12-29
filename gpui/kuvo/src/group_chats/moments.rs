//! What the faces in a group chat act as it goes on, on each member's last row: one that joins peeks in,
//! one whose result it is smiles, and those with nothing to do look towards whoever writes. Nothing is
//! played for what was there as the chat was opened.

use std::collections::HashMap;
use std::time::Duration;

use kuvo_ui::bot::Attention;

use super::{*, chat::{Chat, member_id}};

/// They look a while longer than it takes to write.
const LONGER: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Moments {
    /// Each member's last row, by the member.
    last: HashMap<String, String>,
    /// The last message there was, once it was read.
    through: Option<u64>,
    /// Whose words just came, until the others look away again.
    wrote: Option<(String, Task<()>)>,
}

/// The key of a member's face on the chat's stage.
pub(super) fn key(member: &str) -> String {
    format!("member-{member}")
}

impl Moments {
    pub(super) fn last(&self, member: &str) -> Option<&str> {
        self.last.get(member).map(String::as_str)
    }
}

impl Chat {
    /// Its messages were read again.
    pub(super) fn act_since(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let author = |message: &kuvo_box::group_chats::Message| message.author.as_ref().and_then(|id| person(d, id)).map(|person| member_id(person).to_owned());
        let last = self.rows.iter().filter_map(|row| Some((author(row.message.as_ref()?)?, row.key.clone()))).collect();
        let (before, heard) = (self.moments.through, data.fresh());
        let news: Vec<_> = data.messages.iter().filter_map(|message| Some((message.sequence.as_u64()?, message.kind, author(message))))
            .filter(|(sequence, ..)| before.is_some_and(|before| *sequence > before)).collect();
        // (Several at once are what went on while it couldn't be heard.)
        let news = news.first().filter(|_| heard && news.len() == 1).cloned();
        self.moments.through = data.messages.last().and_then(|message| message.sequence.as_u64()).or(before).or(Some(0));
        self.moments.last = last;
        if let Some((_, kind, who)) = news {
            match (kind, who) {
                (MessageKind::User, _) => self.stage.play(Moment::Heard, cx),
                (MessageKind::Added, Some(who)) => self.stage.faces().play(&key(&who), Moment::Arrives, cx),
                (MessageKind::Speech | MessageKind::Question | MessageKind::Result, Some(who)) => {
                    if kind == MessageKind::Result {
                        self.stage.faces().play(&key(&who), Moment::Done, cx);
                    }
                    let ends = cx.spawn(async move |chat, cx| {
                        cx.background_executor().timer(LONGER).await;
                        chat.update(cx, |chat, cx| {
                            chat.moments.wrote = None;
                            chat.look_aside(cx);
                        })
                        .ok();
                    });
                    self.moments.wrote = Some((who, ends));
                }
                _ => {}
            }
        }
        self.look_aside(cx);
    }

    /// Those with nothing to do look towards whoever writes.
    fn look_aside(&mut self, cx: &mut Context<Self>) {
        let data = self.data.read(cx);
        let Some(d) = &data.detail else { return };
        let writes = data.fresh() && data.writes(d);
        let busy: Vec<&str> = data.at_work(d).into_iter().map(member_id).chain(self.moments.wrote.as_ref().map(|(who, _)| who.as_str())).collect();
        let looks = writes || self.moments.wrote.is_some();
        let eyes: Vec<_> = self.moments.last.keys().map(|member| (key(member), (looks && !busy.contains(&member.as_str())).then_some(Attention::Aside))).collect();
        for (member, attention) in eyes {
            self.stage.faces().attend(&member, attention, cx);
        }
    }

    /// What a member's face does now.
    #[cfg(test)]
    pub(super) fn face_does(&self, member: &str, cx: &App) -> (Option<Moment>, Option<Attention>) {
        self.stage.faces().doing(&key(member), cx)
    }
}
