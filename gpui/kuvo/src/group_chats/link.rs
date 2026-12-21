use super::projection::Projection;
use super::*;
use kuvo_box::messages::Message as Entry;

/// Only explicit message metadata links to a group chat. Its original words
/// remain readable on a computer which doesn't offer group chats.
#[derive(IntoElement)]
pub(crate) struct GroupChatLink {
    group_chat: Reference,
    fallback: String,
}
impl GroupChatLink {
    pub fn of(message: &Entry) -> Option<Self> {
        let (metadata, words) = match message {
            Entry::User(m) => (&m.metadata, &m.text),
            Entry::Synthetic(m) | Entry::System(m) => (&m.metadata, &m.text),
            _ => return None,
        };
        let group_chat = serde_json::from_value(metadata.as_ref()?.pointer("/kuvo/groupChat")?.clone()).ok()?;
        Some(Self {
            group_chat,
            fallback: words.clone(),
        })
    }
}
impl RenderOnce for GroupChatLink {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(workspace) = crate::queue::chat_references::workspace_in(window, cx) else {
            return prose(self.fallback).into_any_element();
        };
        let client = workspace.read(cx).client().clone();
        if !client.advertises(FEATURE) {
            return prose(self.fallback).into_any_element();
        }
        let live = workspace.read(cx).live();
        let group_chat = self.group_chat;
        let wake = workspace
            .read(cx)
            .area_view(crate::area::Area::Bots)
            .and_then(|area| area.read(cx).group_chats())
            .map_or(0, |group_chats| group_chats.read(cx).wake);
        let view = window.use_keyed_state(SharedString::from(format!("{}-{wake}", key(&group_chat))), cx, |_, cx| {
            let mut v = Projection::new(client, group_chat.clone(), live, false);
            v.read(cx);
            v
        });
        let data = view.read(cx);
        let mut card = Card::new().selector("group-chat-card");
        if let Some(d) = &data.detail {
            let mut body = col().gap(S3).child(
                line()
                    .flex_wrap()
                    .child(icon(I::Bots, cx))
                    .child(prose(d.summary.name.clone()).medium())
                    .when(d.result.is_some() && data.fresh(), |row| row.child(note(d.status.clone(), cx)))
                    .when(!data.fresh(), |row| row.child(note("Last saved copy", cx))),
            );
            if let Some(result) = &d.result {
                body = body
                    .child(kuvo_ui::markdown::Markdown::new(SharedString::from(format!("group-chat-card-{}", result.id)), &result.summary))
                    .children(result.tasks.iter().map(|t| note(format!("{} · {}", kuvo_ui::markdown::plain_text(&t.task), t.words), cx)));
            } else {
                body = body.children(d.purpose.clone().map(prose));
                let joined: Vec<_> = d.members.iter().filter(|m| m.admission == Admission::Joined).collect();
                body = body.child(line().flex_wrap().children(joined.iter().map(|m| face(&m.person, S6, cx))).child(note(
                    crate::groups::chat::joined(&joined.iter().map(|m| m.person.name.clone()).collect::<Vec<_>>()),
                    cx,
                )));
            }
            card = card.child(body);
        } else if data.problem.is_none() {
            card = card.child(LoadingLabel::new("group-chat-link-loading", "Loading group chat…"));
        }
        if let Some(why) = &data.problem {
            card = card.child(prose(self.fallback)).child(Projection::retry(&view, why));
        }
        let receipt = data.detail.as_ref().and_then(|d| d.result.as_ref()?.note.as_ref());
        let workspace = workspace.downgrade();
        card.child(
            line()
                .flex_wrap()
                .when_some(receipt, |row, n| row.child(icon(I::Queue, cx)).child(note(n.words.clone(), cx)))
                .child(div().flex_1())
                .child(
                    div().debug_selector(|| "open-group-chat".into()).child(
                        Button::new("group-chat-open", "Open Group Chat")
                            .size(ButtonSize::Small)
                            .icon_after(I::ChevronRight)
                            .on_click(move |_, window, cx| {
                                workspace.update(cx, |v, cx| v.open_group_chat(&group_chat, window, cx)).ok();
                            }),
                    ),
                ),
        )
        .into_any_element()
    }
}
