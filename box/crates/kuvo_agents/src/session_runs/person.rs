//! What an agent is told of the person as a message comes to it without them: at the end of its
//! prompt, whether they're at a computer, and, as it begins a bot's turn, who reads what it says, for every agent alike, never in the conversation the person reads.

use kuvo_store::{bot_turns, bot_words, at_computer::{Presence, waited_for_return}, message_origin::persons_word};
use serde_json::Value;
use tokio::sync::watch;

use super::Service;
use crate::{inbox::Input, session::Prompt};

/// Whether a message came to its conversation without the person: a wake-up, a command that
/// ended, another agent's letter, its sessions' news. Never their own words or answer, a
/// subagent's message or a group chat's turn.
fn without_the_person(input: &Input) -> bool {
    if input.is_compaction() || input.card_answer.is_some() {
        return false;
    }
    let row = input.row();
    let kuvo = &row["metadata"]["kuvo"];
    let text = row["text"].as_str().unwrap_or_default();
    // (What they wrote with news added after it is still theirs.)
    let theirs = kuvo["routineOriginalBytes"].is_u64() || persons_word(&row) || text.starts_with("[Not now]");
    let group = text.starts_with("[Work from ") || kuvo.as_object().is_some_and(|kuvo| kuvo.keys().any(|key| key.starts_with("group")));
    !theirs && !group && !kuvo["relayedTo"].is_string()
}

/// The line for `input`, none for one the person is behind.
fn line(input: &Input, presence: Presence, now: i64) -> Option<String> {
    let waited = input.metadata.as_ref()
        .and_then(|metadata| metadata.get("kuvo"))
        .and_then(|kuvo| kuvo.pointer("/wake/occurrence"))
        .and_then(Value::as_str)
        .is_some_and(waited_for_return);
    without_the_person(input).then(|| if waited { presence.back_line(now) } else { presence.line(now) })
}

/// Who reads what a bot says to `input`, as that begins its turn; none where the person is behind
/// it, or it goes on with a turn.
fn readers(input: &Input) -> Option<&'static str> {
    let kuvo = input.row()["metadata"]["kuvo"].take();
    (without_the_person(input) && kuvo["goesOn"] != true).then(|| bot_words::who_reads(bot_turns::owed(&kuvo)))
}

impl Service {
    /// Change only the agent's prompt. The chat and user_request both use the
    /// original input, including on agents with fixed standing instructions.
    pub(super) async fn say_of_job(&self, session: &str, input: &Input, prompt: &mut Prompt, earlier: Option<&[String]>) {
        if input.card_answer.is_none() && bot_turns::job_message(&input.row())
            && let Some(words) = self.store.job_note(&self.settings.home, session, earlier.map(|ids| (input.id.as_str(), ids))).await
        {
            prompt.text.push_str(&format!("\n\n<system-reminder>\n{words}\n</system-reminder>"));
        }
    }

    /// Tells a bot who reads what it says in the turn `input` begins.
    pub(super) fn say_who_reads(&self, input: &Input, prompt: &mut Prompt) {
        if let Some(line) = readers(input) {
            prompt.text = format!("{}\n\n{line}", prompt.text.trim_end());
        }
    }

    /// Adds the line to what the agent is handed.
    pub(super) fn say_of_the_person(&self, input: &Input, prompt: &mut Prompt) {
        let presence = self.person.get().map(|person| *person.borrow());
        if let Some(line) = presence.and_then(|presence| line(input, presence, kuvo_store::now_ms())) {
            prompt.text = format!("{}\n\n{line}", prompt.text.trim_end());
        }
    }
}

/// Whether the person is at one of their computers, as the box knows it.
pub type Person = watch::Receiver<Presence>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::Delivery;
    use serde_json::json;

    fn input(text: &str, kuvo: Value) -> Input {
        let mut input = Input::new("msg_1".into(), text.into(), Vec::new(), Delivery::Queue);
        input.metadata = json!({ "kuvo": kuvo }).as_object().cloned();
        input
    }

    #[test]
    fn the_line_goes_on_what_comes_without_the_person_and_never_on_their_own_words() {
        for (text, kuvo) in [
            ("[Wake-up] Check CI", json!({"wake":{"occurrence":"1800000000-Abc"}})),
            ("[Wake-up] 2 background commands ended", json!({"wake":{"occurrence":"background-command:1","summary":"2 background commands ended"}})),
            ("[Message from Mira (bot)]\n\nDone.", json!({"note":{"from":"Mira"}})),
            ("[Session finished] \"Parser\" (address ses_p), after 3 min:\nAll done.", json!({"note":{"from":"Its sessions","line":"“Parser” finished"}})),
            ("[Limit reset] Your usage limit reset. Go on with what you were doing.", json!({"note":{"from":"Kuvo","line":""}})),
        ] {
            assert!(without_the_person(&input(text, kuvo)), "{text}");
        }
        for (text, kuvo) in [
            ("Ship it", json!({})),
            ("Ship it\n\nMeanwhile:\n\n[Wake-up] Check CI", json!({"routineOriginalBytes":7,"wake":{"occurrence":"x","summary":"Check CI"}})),
            ("[The user answered] Yes", json!({"note":{"from":"Your answer","line":"You answered"}})),
            ("[Not now] Later", json!({"note":{"from":"Kuvo"}})),
            ("[Decision changed] The user changed their answer", json!({"note":"askAnswer"})),
            ("[Work from Team · Ada]\n\nWrite the notes", json!({"groupCard":"grp_a","groupWork":true})),
            ("Go on", json!({"relayedTo":"ses_child","note":{"from":"Kuvo"}})),
        ] {
            assert!(!without_the_person(&input(text, kuvo)), "{text}");
        }
    }

    #[test]
    fn a_bot_is_told_who_reads_what_it_says() {
        let quiet = Some(bot_words::who_reads(false));
        let theirs = Some(bot_words::who_reads(true));
        for (text, kuvo, line) in [
            ("[Session finished] \"Parser\" (address ses_p):\nDone.", json!({"note":{"from":"Its sessions","line":"“Parser” finished"}}), quiet),
            ("[Session finished] \"Parser\" (address ses_p):\nDone.", json!({"note":{"from":"Its sessions","line":"“Parser” finished"},"answersYou":true}), theirs),
            ("[Wake-up] Check CI", json!({"wake":{"occurrence":"1800000000-Abc","for":"bot"}}), quiet),
            ("[Wake-up] Say good morning", json!({"wake":{"occurrence":"1800000000-Abc"}}), theirs),
            ("[Limit reset] Go on.", json!({"note":{"from":"Kuvo","line":""},"goesOn":true}), None),
            ("Ship it", json!({}), None),
        ] {
            assert_eq!(readers(&input(text, kuvo)), line, "{text}");
        }
    }

    #[test]
    fn a_wake_up_that_waited_for_them_says_they_are_back() {
        let back = input("[Wake-up] Ask about the migration", json!({"wake":{"occurrence":"1800000000-Abc-back"}}));
        assert!(line(&back, Presence::Here, 0).unwrap().starts_with("[The user is back."));
        let timed = input("[Wake-up] Ask", json!({"wake":{"occurrence":"1800000000-Abc"}}));
        assert!(line(&timed, Presence::Here, 0).unwrap().starts_with("[The user is at a computer now."));
        assert_eq!(line(&timed, Presence::Unknown, 0).unwrap(), "[Kuvo can't tell whether the user is at a computer.]");
    }
}
