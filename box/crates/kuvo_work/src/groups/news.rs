//! A group's meeting and a completed part are news from that group, not a seat.
use super::store::{Group, Kind, Message};
use crate::notices::{
    Notice,
    words::{SENTENCE_LONGEST, one_sentence},
};
use serde_json::json;

fn about(group: &Group) -> Notice {
    Notice {
        title: group.name.clone(),
        category: "message".into(),
        thread: Some(group.id.clone()),
        data: [("group".into(), json!(group.id))].into_iter().collect(),
        ..Notice::default()
    }
}

pub fn met(group: &Group, last: Option<&Message>, who: Option<&str>) -> Notice {
    let mut notice = about(group);
    if let Some(last) = last {
        notice.subtitle = who.filter(|who| !who.is_empty()).map(|who| {
            if last.kind == Kind::WrapUp {
                format!("{who}’s wrap-up")
            } else {
                who.to_owned()
            }
        });
        notice.body = Some(one_sentence(&last.text, SENTENCE_LONGEST));
    } else {
        notice.body = Some("The meeting came, but no one could take part.".into());
    }
    notice
}

pub fn done(group: &Group, who: &str, text: &str) -> Notice {
    let mut notice = about(group);
    notice.subtitle = Some(format!("{who} finished its part"));
    notice.body = Some(one_sentence(text, SENTENCE_LONGEST));
    notice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_opens_the_group() {
        let group = serde_json::from_value(json!({"id":"grp_a","name":"Release","members":[],"seats":{},"heard":{},"created":"1970-01-01T00:00:00Z"})).unwrap();
        let wrap = serde_json::from_value(json!({"id":"gm_a","author":"bot_a","kind":"wrapUp","time":"2026-10-22T08:00:00Z","text":"We ship Friday. Notes follow."})).unwrap();
        let notice = met(&group, Some(&wrap), Some("Ada"));
        assert_eq!(notice.subtitle.as_deref(), Some("Ada’s wrap-up"));
        assert_eq!(notice.data["group"], "grp_a");
        assert_eq!(notice.thread.as_deref(), Some("grp_a"));
        assert_eq!(notice.category, "message");
        assert_eq!(
            met(&group, None, None).body.as_deref(),
            Some("The meeting came, but no one could take part.")
        );
        assert_eq!(
            done(&group, "Ada", "Done.").subtitle.as_deref(),
            Some("Ada finished its part")
        );
    }
}
