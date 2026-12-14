//! Both pickers use the same bots. Build their rows with the generated route types so a
//! change to the optional bot or its look is checked when the stand-in compiles.
use kuvo_protocol::json::{Null, Nullable};
use kuvo_protocol::routes::types::{
    GetKuvoSessionsIdMentionsStatus200MentionsItem as Mention,
    GetKuvoSessionsIdMentionsStatus200MentionsItemBot as Face,
    GetKuvoSessionsIdMentionsStatus200MentionsItemKind as Kind,
};
use serde_json::Value;

fn bot(row: &Value, member: bool) -> Mention {
    let title = row["name"].as_str().unwrap().to_owned();
    let detail = if member { "In this chat" } else { row["job"].as_str().filter(|job| !job.is_empty()).unwrap_or("Bot") };
    let detail = match row["computer"].as_str() {
        Some(computer) => format!("{detail} · on {computer}"),
        None => detail.to_owned(),
    };
    let session = row["session"].as_str().filter(|id| !id.is_empty());
    Mention {
        text: format!("@{title}"),
        title,
        detail: Nullable::Value(detail),
        kind: Kind::Bot,
        session: session.map_or(Nullable::Null(Null), |id| Nullable::Value(id.to_owned())),
        bot: Some(Face {
            id: row["id"].as_str().unwrap().to_owned(),
            look: serde_json::from_value(row["look"].clone()).expect("a stand-in bot's look"),
        }),
    }
}

pub(super) fn suggestions(bots: &[Value], members: &[String], exclude: Option<&str>, typed: &str) -> Vec<Mention> {
    let typed = typed.to_lowercase();
    let rank = |rows: &mut Vec<Mention>| {
        rows.retain(|row| row.title.to_lowercase().contains(&typed));
        rows.sort_by_key(|row| !row.title.to_lowercase().starts_with(&typed));
    };
    let mut first: Vec<_> = members.iter()
        .filter_map(|id| bots.iter().find(|row| row["id"] == id.as_str()))
        .map(|row| bot(row, true))
        .collect();
    let mut others: Vec<_> = bots.iter()
        .filter(|row| !members.iter().any(|id| row["id"] == id.as_str()))
        .map(|row| bot(row, false))
        .collect();
    for (title, session, detail) in [("Rate limits per API key", "ses_limits", "API"), ("Move the blog to the new CMS", "ses_cms", "Website")] {
        others.push(Mention {
            text: format!("@{title}"),
            title: title.into(),
            detail: Nullable::Value(detail.into()),
            kind: Kind::Session,
            session: Nullable::Value(session.into()),
            bot: None,
        });
    }
    others.retain(|row| {
        !matches!(&row.session, Nullable::Value(id) if exclude == Some(id.as_str()))
            && !first.iter().any(|member| member.title.eq_ignore_ascii_case(&row.title) || member.session == row.session)
    });
    rank(&mut first);
    rank(&mut others);
    first.extend(others);
    first.truncate(8);
    first
}
