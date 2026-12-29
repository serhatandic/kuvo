//! Durable letter retries through the actual files and mail envelope. The engine boundary stands
//! in for the normal idempotent submission endpoint.

use std::{collections::HashSet, fs};

use kuvo_peers::outbox::{
    Delivered, Delivery, Id, IncomingLetter, LETTER_PART, Letter, Outbox, Outgoing, Receipts,
    Settlement,
};
use kuvo_peers::PeerMailParts;
use kuvo_wire::mail::{Envelope, MAX_PLAINTEXT};
use serde_json::json;

const NOW: u64 = 1_760_000_000_000;
const DESTINATION: [u8; 32] = [8; 32];

fn id(value: &str) -> Id {
    value.to_owned().try_into().unwrap()
}

fn letter(at: u64, text: &str) -> Letter {
    serde_json::from_value(json!({ "to": "ses_test", "text": text, "at": at })).unwrap()
}

/// The one mail a short letter goes as, to any computer.
fn mail(outgoing: Outgoing) -> Envelope {
    let mut older = outgoing.mails(false).unwrap();
    assert_eq!(older, outgoing.mails(true).unwrap());
    assert_eq!(older.len(), 1);
    older.remove(0)
}

fn receipt(id: &Id) -> Delivered {
    serde_json::from_value(json!({ "id": id, "ok": true })).unwrap()
}

#[test]
fn a_letter_survives_both_restarts_and_an_unheard_acknowledgment() {
    let sender = tempfile::tempdir().unwrap();
    let receiver = tempfile::tempdir().unwrap();
    let id = id("ltr_repeat");
    let letter = letter(NOW, "How did the check go?");
    let mut outbox = Outbox::open(sender.path()).unwrap();
    assert!(outbox.enqueue(&id, &letter).unwrap());
    assert!(outbox.due(NOW, false).unwrap().is_empty());
    assert_eq!(outbox.due(NOW, true).unwrap()[0].id, id);

    let first = mail(outbox.attempt(&id, &DESTINATION, NOW).unwrap().unwrap());
    assert_eq!(first.0["letter"]["text"], letter.text);
    assert!(outbox.due(NOW + 59_999, true).unwrap().is_empty());
    assert_eq!(
        outbox.settle(&[9; 32], &receipt(&id), NOW).unwrap(),
        Settlement::Ignored
    );

    let mut seen = Receipts::open(receiver.path()).unwrap();
    let Delivery::Submit { prompt } = seen.begin(&id, false, NOW).unwrap() else {
        panic!("the receiver has never seen the letter");
    };
    let mut engine = HashSet::from([prompt.clone()]);
    // The message reached the engine. The receiver went down before saving the receipt.
    drop(seen);
    drop(outbox);

    let mut outbox = Outbox::open(sender.path()).unwrap();
    let resent = mail(
        outbox
            .attempt(&id, &DESTINATION, NOW + 60_000)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(first.0["letter"], resent.0["letter"]);
    let mut seen = Receipts::open(receiver.path()).unwrap();
    let Delivery::Submit { prompt: retried } = seen.begin(&id, false, NOW + 60_000).unwrap() else {
        panic!("the engine's acceptance was unheard");
    };
    assert_eq!(retried, prompt);
    assert!(
        !engine.insert(retried),
        "the engine has this message ID already"
    );
    seen.accepted(&id, false, NOW + 60_000).unwrap();
    drop(seen);
    assert_eq!(
        Receipts::open(receiver.path())
            .unwrap()
            .begin(&id, false, NOW + 60_001)
            .unwrap(),
        Delivery::Seen
    );
    assert_eq!(engine.len(), 1);

    assert_eq!(
        outbox
            .settle(&DESTINATION, &receipt(&id), NOW + 60_000)
            .unwrap(),
        Settlement::Delivered
    );
    drop(outbox);
    let mut outbox = Outbox::open(sender.path()).unwrap();
    assert!(outbox.due(NOW + 120_000, true).unwrap().is_empty());
    assert!(!outbox.enqueue(&id, &letter).unwrap());
}

// News of sessions that waited here says when it was as it first goes, and the same each time after;
// what's a week old isn't sent.
#[test]
fn news_that_waited_says_when_it_was_and_goes_after_a_week() {
    const DAY: u64 = 86_400_000;
    let run = tempfile::tempdir().unwrap();
    let id = id("ltr_news");
    let news = |ended: &[u64]| -> Letter {
        let news: Vec<_> = ended.iter().map(|at| json!({ "text": format!("Ended {}:\nDone.", at % 10), "ended": at })).collect();
        serde_json::from_value(json!({ "to": "ses_test", "text": "All", "at": NOW, "note": { "from": "News" }, "news": news })).unwrap()
    };
    let mut outbox = Outbox::open(run.path()).unwrap();
    outbox.enqueue(&id, &news(&[NOW - 6 * DAY + 1, NOW + 2])).unwrap();
    let mut sent = |at: u64| mail(outbox.attempt(&id, &DESTINATION, at).unwrap().unwrap()).0["letter"].clone();
    let first = sent(NOW + 2 * DAY + 2);
    assert_eq!(first["text"], "Ended 2:\n(This was 2 days ago. It couldn't reach you until now.)\nDone.");
    assert_eq!(first.get("news"), None);
    assert_eq!(sent(NOW + 3 * DAY)["text"], first["text"]);
    assert_eq!(outbox.due(NOW + 7 * DAY + 2, true).unwrap().len(), 1);
    assert!(outbox.due(NOW + 7 * DAY + 3, true).unwrap().is_empty());
}

#[test]
fn expired_and_refused_letters_cannot_be_sent_from_the_outbox_again() {
    let run = tempfile::tempdir().unwrap();
    let expired = id("ltr_expired");
    let refused = id("ltr_refused");
    let mut outbox = Outbox::open(run.path()).unwrap();
    let letter = letter(NOW - 172_800_001, "Old");
    assert!(outbox.enqueue(&expired, &letter).unwrap());
    assert!(outbox.due(NOW, true).unwrap().is_empty());
    assert!(!outbox.enqueue(&expired, &letter).unwrap());

    outbox.enqueue(&refused, &self::letter(NOW, "New")).unwrap();
    outbox
        .attempt(&refused, &DESTINATION, NOW)
        .unwrap()
        .unwrap();
    let mut response = receipt(&refused);
    response.ok = false;
    response.retry = Some(true);
    assert_eq!(
        outbox.settle(&DESTINATION, &response, NOW).unwrap(),
        Settlement::Retry
    );
    assert_eq!(outbox.due(NOW + 60_000, true).unwrap()[0].id, refused);
    response.retry = Some(false);
    response.why = Some("That conversation doesn't take messages.".into());
    assert_eq!(
        outbox
            .settle(&DESTINATION, &response, NOW + 60_000)
            .unwrap(),
        Settlement::Refused
    );
    drop(outbox);
    assert!(
        Outbox::open(run.path())
            .unwrap()
            .due(NOW + 120_000, true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_cut_short_settlement_is_reconciled_before_the_next_send() {
    let run = tempfile::tempdir().unwrap();
    let id = id("ltr_interrupted");
    let mut outbox = Outbox::open(run.path()).unwrap();
    outbox
        .enqueue(&id, &letter(NOW, "Do not send again"))
        .unwrap();
    drop(outbox);
    // Cut power after writing the terminal state, before removing the pending entry.
    let sending = run.path().join("outbox/sending");
    fs::write(
        sending.join("ltr_interrupted.failed"),
        serde_json::to_vec(&serde_json::json!({ "letter": letter(NOW, "Do not send again"), "why": "Refused", "said": false })).unwrap(),
    )
    .unwrap();
    let mut outbox = Outbox::open(run.path()).unwrap();
    assert!(outbox.due(NOW, true).unwrap().is_empty());
    assert!(!sending.join("ltr_interrupted.json").exists());
    assert!(sending.join("ltr_interrupted.failed").exists());
}

#[test]
fn legacy_letters_are_sent_oldest_first_and_never_split_a_character() {
    let run = tempfile::tempdir().unwrap();
    let sending = run.path().join("outbox/sending");
    fs::create_dir_all(&sending).unwrap();
    let first_id = id("ltr_first");
    let mut first = letter(NOW, &format!("{}{}", "x".repeat(23_999), "👋"));
    first.wait = true;
    fs::write(
        sending.join("ltr_first.json"),
        serde_json::to_vec(&first).unwrap(),
    )
    .unwrap();
    let mut outbox = Outbox::open(run.path()).unwrap();
    let second_id = id("ltr_second");
    outbox
        .enqueue(&second_id, &letter(NOW + 1, "second"))
        .unwrap();
    let ids: Vec<_> = outbox
        .due(NOW + 1, true)
        .unwrap()
        .into_iter()
        .map(|pending| pending.id)
        .collect();
    assert_eq!(ids, [first_id.clone()]);
    // (Under the 32,000 characters a computer from before keeps, and in one mail: whole to it too.)
    let wire = mail(
        outbox
            .attempt(&first_id, &DESTINATION, NOW + 1)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(wire.0["letter"]["text"], first.text);
    assert_eq!(
        outbox
            .settle(&DESTINATION, &receipt(&first_id), NOW + 1)
            .unwrap(),
        Settlement::WaitingForAnswer
    );
    // Waiting for an answer is independent of sending the next letter.
    let next = outbox.due(NOW + 1, true).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].id, second_id);
    assert!(run.path().join("replies/ltr_first.wait").exists());
    assert!(!outbox.enqueue(&first_id, &first).unwrap());
}

#[test]
fn a_note_reseals_on_retry_and_is_remembered_longer_than_an_ordinary_letter() {
    let sender = tempfile::tempdir().unwrap();
    let receiver = tempfile::tempdir().unwrap();
    let mut outbox = Outbox::open(sender.path()).unwrap();
    let id = id("ltr_note");
    let mut note = letter(NOW, "The conversation moved");
    note.note = Some(json!({ "words": note.text }).as_object().unwrap().clone());
    assert!(outbox.enqueue(&id, &note).unwrap());
    let sent = mail(
        outbox
            .attempt(&id, &DESTINATION, NOW + 3 * 86_400_000)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(sent.0["letter"]["made"], NOW);
    assert_eq!(sent.0["letter"]["at"], NOW + 3 * 86_400_000);

    let mut receipts = Receipts::open(receiver.path()).unwrap();
    receipts.accepted(&id, true, NOW).unwrap();
    let ordinary = self::id("ltr_old_letter");
    receipts.accepted(&ordinary, false, NOW).unwrap();
    assert_eq!(
        receipts.begin(&id, true, NOW + 3 * 86_400_000).unwrap(),
        Delivery::Seen
    );
    assert!(matches!(
        receipts
            .begin(&ordinary, false, NOW + 3 * 86_400_000)
            .unwrap(),
        Delivery::Submit { .. }
    ));
}

#[test]
fn a_refusal_becomes_one_failure_notice_even_if_the_resident_restarts() {
    use kuvo_peers::outbox::FailureContext;
    let run = tempfile::tempdir().unwrap();
    let id = id("ltr_refusal");
    let mut sent = letter(NOW, "What happened?");
    sent.from = Some("ses_sender".into());
    let mut outbox = Outbox::open(run.path()).unwrap();
    outbox.enqueue(&id, &sent).unwrap();
    outbox.attempt(&id, &DESTINATION, NOW).unwrap().unwrap();
    let mut receipt = receipt(&id);
    receipt.ok = false;
    receipt.why = Some("That conversation doesn't take messages.".into());
    assert_eq!(
        outbox.settle(&DESTINATION, &receipt, NOW).unwrap(),
        Settlement::Refused
    );
    drop(outbox);

    let mut outbox = Outbox::open(run.path()).unwrap();
    let where_it_went = |_: &Id, _: &Letter| FailureContext {
        conversation: "Planning".into(),
        computer: "Studio".into(),
        tool_waiting: false,
    };
    for now in [NOW, NOW + 1] {
        outbox
            .finish_failures(&[7; 32], now, where_it_went)
            .unwrap();
    }
    let queued = outbox.due(NOW + 2, true).unwrap();
    assert_eq!(queued.len(), 1);
    assert_ne!(queued[0].id, id);
    let notice = &queued[0].letter;
    assert_eq!(notice.to, "ses_sender");
    assert_eq!(
        notice.text,
        "[Not delivered] Your message to Planning on Studio wasn't delivered: Studio said \"That conversation doesn't take messages.\""
    );
    assert_eq!(notice.note.as_ref().unwrap()["words"], notice.text);
    assert_eq!(notice.note.as_ref().unwrap()["sendResult"], json!({"outcome":"failed","target":"Planning","words":"It wasn't delivered."}));
}

#[test]
fn a_mail_replayed_after_one_day_is_refused_before_delivery() {
    use kuvo_peers::outbox::IncomingLetter;
    let at = NOW - 86_400_001;
    let mut wire = json!({"id":"ltr_old","to":"ses_a","text":"A replay","wait":false,"at":at});
    let letter: IncomingLetter = serde_json::from_value(wire.clone()).unwrap();
    let refusal = letter.refusal(NOW).unwrap();
    assert_eq!((refusal.ok, refusal.retry), (false, None));
    assert_eq!(refusal.why.as_deref(), Some("It's too old to deliver."));
    wire["note"] = json!({"from":"Your other computers","words":"A replay","delivery":"queue"});
    let letter: IncomingLetter = serde_json::from_value(wire).unwrap();
    assert_eq!(letter.refusal(NOW).unwrap().retry, Some(true));
}

#[test]
fn failed_relay_send_does_not_block_immediate_retry() {
    let run = tempfile::tempdir().unwrap();
    let id = id("ltr_retry01");
    let mut outbox = Outbox::open(run.path()).unwrap();
    outbox.enqueue(&id, &letter(NOW, "Hello")).unwrap();
    assert!(outbox.attempt(&id, &DESTINATION, NOW).unwrap().is_some());
    assert!(outbox.due(NOW + 1_000, true).unwrap().is_empty());

    outbox.cancel_try(&id);
    assert_eq!(outbox.due(NOW + 1_000, true).unwrap().len(), 1);
    assert!(
        outbox
            .attempt(&id, &DESTINATION, NOW + 1_000)
            .unwrap()
            .is_some()
    );
}

/// A letter left in a fresh outbox, as it goes on its first try.
fn outgoing(id: &Id, text: &str) -> (tempfile::TempDir, Outbox, Outgoing) {
    let run = tempfile::tempdir().unwrap();
    let mut outbox = Outbox::open(run.path()).unwrap();
    let mut sent = letter(NOW, text);
    sent.from = Some("ses_sender".into());
    sent.other.insert("delivery".into(), "now".into());
    outbox.enqueue(id, &sent).unwrap();
    let outgoing = outbox.attempt(id, &DESTINATION, NOW).unwrap().unwrap();
    (run, outbox, outgoing)
}

/// What the receiving computer does with each `letterPart`: the letter once every part is in.
fn put_together(parts: &mut PeerMailParts, mails: &[Envelope]) -> Option<IncomingLetter> {
    let mut whole = None;
    for mail in mails {
        assert!(mail.encode().len() <= MAX_PLAINTEXT);
        assert!(!mail.0.contains_key("letter"));
        if let Some((value, id)) = parts.take_part("peer_sender", &mail.0[LETTER_PART]) {
            let letter: IncomingLetter = serde_json::from_value(value).unwrap();
            assert_eq!(id.as_deref(), Some(letter.id.as_str()));
            assert!(whole.replace(letter).is_none());
        }
    }
    whole
}

/// Where a letter stops fitting in one mail: one more character and it goes in parts, whole, to a
/// computer that puts them together. Past 32,000 characters, one from before that is told of the
/// cut in the text it gets, never handed less as if it were all.
#[test]
fn a_letter_one_character_past_a_mail_goes_whole_in_parts() {
    let id = id("ltr_boundary");
    let one_mail = |n: usize| outgoing(&id, &"a".repeat(n)).2.mails(true).unwrap().len() == 1;
    let (mut fits, mut over) = (1, 80_000);
    assert!(one_mail(fits) && !one_mail(over));
    while over - fits > 1 {
        let middle = (fits + over) / 2;
        if one_mail(middle) { fits = middle } else { over = middle }
    }
    let longest = "a".repeat(fits);
    let (_run, _, at_most) = outgoing(&id, &longest);
    let mails = at_most.mails(true).unwrap();
    assert_eq!(mails[0].0["letter"]["text"], longest);
    assert!(mails[0].encode().len() <= MAX_PLAINTEXT);

    let past = "a".repeat(fits + 1);
    let (_run, _, past_one) = outgoing(&id, &past);
    let mails = past_one.mails(true).unwrap();
    assert!(mails.len() > 1);
    let letter = put_together(&mut PeerMailParts::default(), &mails).expect("every part came");
    assert_eq!(letter.letter.text, past);
    assert_eq!((letter.id, letter.letter.from.as_deref(), letter.letter.to.as_str()), (id.clone(), Some("ses_sender"), "ses_test"));
    assert_eq!(letter.letter.other["delivery"], "now");
    assert!(kuvo_peers::outbox::goes_whole(&past, true));

    // A computer from before keeps 32,000 characters of a letter: those it gets whole, one more is cut and said.
    for (n, whole) in [(32_000, true), (32_001, false)] {
        let text = "a".repeat(n);
        let (_run, _, to_older) = outgoing(&id, &text);
        let mails = to_older.mails(false).unwrap();
        assert_eq!(mails.len(), 1);
        let got = mails[0].0["letter"]["text"].as_str().unwrap();
        assert_eq!(got == text, whole, "{n}");
        assert_eq!(kuvo_peers::outbox::goes_whole(&text, false), whole);
        if !whole {
            assert!(got.ends_with("[Cut short here: 8001 more characters didn't fit in a message to this computer. Ask its sender for the rest.]"));
            assert!(text.starts_with(got.split("\n\n[Cut short here").next().unwrap()));
        }
    }
}

/// Text of many bytes to the character, far past one mail: whole and in order at a computer that
/// takes parts, never a character split, and to an older one a cut at a character with the cut said.
#[test]
fn a_long_multibyte_letter_arrives_whole_and_never_splits_a_character() {
    let id = id("ltr_multibyte");
    let text: String = (0..100_000).map(|i| ["ğ", "😀", "中", "a", "\n"][i % 5]).collect();
    assert!(text.len() > 2 * MAX_PLAINTEXT);
    let (_run, _, outgoing) = outgoing(&id, &text);
    let mails = outgoing.mails(true).unwrap();
    assert!(mails.len() > 2);
    // (Parts may come in any order.)
    let mut shuffled = mails.clone();
    shuffled.reverse();
    let letter = put_together(&mut PeerMailParts::default(), &shuffled).unwrap();
    assert_eq!(letter.letter.text, text);

    let older = outgoing.mails(false).unwrap();
    let got = older[0].0["letter"]["text"].as_str().unwrap();
    let (kept, said) = got.split_once("\n\n[Cut short here: ").unwrap();
    assert!(text.starts_with(kept) && kept.len() <= 24_000 && !kept.is_empty());
    assert_eq!(said, format!("{} more characters didn't fit in a message to this computer. Ask its sender for the rest.]", text[kept.len()..].chars().count()));
    assert!(got.encode_utf16().count() <= 32_000);
    // (What the tool promises a computer from before takes: 15,000 characters of four bytes each.)
    assert!(kuvo_peers::outbox::goes_whole(&"😀".repeat(15_000), false));
}

/// Each minute's resend sends the same parts again: one lost the first time is made up by the
/// next, another letter of the same words never completes this one, and the letter that comes
/// together twice is delivered once.
#[test]
fn a_resent_letter_in_parts_is_delivered_once() {
    let first_id = id("ltr_resentParts");
    let text = "word ".repeat(30_000);
    let (_run, mut outbox, first) = outgoing(&first_id, &text);
    let sent = first.mails(true).unwrap();
    let resent = outbox
        .attempt(&first_id, &DESTINATION, NOW + 60_000)
        .unwrap()
        .unwrap()
        .mails(true)
        .unwrap();
    let parts = |mails: &[Envelope]| mails.iter().map(|mail| mail.0[LETTER_PART].clone()).collect::<Vec<_>>();
    assert_eq!(parts(&sent), parts(&resent));

    let other_id = id("ltr_sameWords");
    let (_other_run, _, other) = outgoing(&other_id, &text);
    let other = other.mails(true).unwrap();

    let mut receiving = PeerMailParts::default();
    // The first try's last part is lost; the other letter's parts come in between.
    assert!(put_together(&mut receiving, &sent[..sent.len() - 1]).is_none());
    assert!(put_together(&mut receiving, &other[1..]).is_none());
    let letter = put_together(&mut receiving, &resent[sent.len() - 1..]).expect("the resend completes it");
    assert_eq!((letter.id.clone(), letter.letter.text.as_str()), (first_id.clone(), text.as_str()));
    assert_eq!(put_together(&mut receiving, &other[..1]).unwrap().id, other_id);

    let receiver = tempfile::tempdir().unwrap();
    let mut seen = Receipts::open(receiver.path()).unwrap();
    assert!(matches!(seen.begin(&letter.id, false, NOW).unwrap(), Delivery::Submit { .. }));
    seen.accepted(&letter.id, false, NOW).unwrap();
    let again = put_together(&mut receiving, &resent).expect("the resend comes together too");
    assert_eq!(seen.begin(&again.id, false, NOW + 60_000).unwrap(), Delivery::Seen);
}

/// Past what parts carry together, a letter goes cut with the cut said, and the tool knows not to
/// leave one that long.
#[test]
fn past_what_parts_carry_a_letter_is_cut_and_the_cut_said() {
    let id = id("ltr_tooLong");
    assert!(kuvo_peers::outbox::goes_whole(&"a".repeat(400_000), true));
    let text = "a".repeat(600_000);
    assert!(!kuvo_peers::outbox::goes_whole(&text, true));
    let (_run, _, outgoing) = outgoing(&id, &text);
    let mails = outgoing.mails(true).unwrap();
    assert_eq!(mails.len(), 1);
    let got = mails[0].0["letter"]["text"].as_str().unwrap();
    assert!(got.ends_with("[Cut short here: 576000 more characters didn't fit in a message to this computer. Ask its sender for the rest.]"));
    // (This computer's own conversations get it whole.)
    assert_eq!(outgoing.letter().unwrap().letter.text, text);
}

#[test]
fn letters_in_one_millisecond_keep_publication_order_across_restart() {
    let run = tempfile::tempdir().unwrap();
    let first = id("ltr_zzfirst");
    let second = id("ltr_aalater");
    let mut outbox = Outbox::open(run.path()).unwrap();
    outbox.enqueue(&first, &letter(NOW, "First")).unwrap();
    outbox.enqueue(&second, &letter(NOW, "Second")).unwrap();
    drop(outbox);
    let mut outbox = Outbox::open(run.path()).unwrap();
    let heads = outbox.due(NOW + 1, true).unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].id, first);
    outbox.attempt(&first, &DESTINATION, NOW + 1).unwrap().unwrap();
    outbox.settle(&DESTINATION, &receipt(&first), NOW + 1).unwrap();
    assert_eq!(outbox.due(NOW + 2, true).unwrap()[0].id, second);
}

#[test]
fn an_unconfirmed_letter_releases_the_next_only_after_the_delivery_window() {
    let run = tempfile::tempdir().unwrap();
    let (first, next) = (id("ltr_first"), id("ltr_next"));
    let mut outbox = Outbox::open(run.path()).unwrap();
    outbox.enqueue(&first, &letter(NOW, "First")).unwrap();
    outbox.attempt(&first, &DESTINATION, NOW).unwrap().unwrap();
    outbox.enqueue(&next, &letter(NOW + 1_000, "Second")).unwrap();
    let last = NOW + 86_400_000;
    let due = |outbox: &mut Outbox, at| outbox.due(at, true).unwrap()
        .into_iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(due(&mut outbox, last), [first.clone()]);
    drop(outbox);
    let mut outbox = Outbox::open(run.path()).unwrap();
    assert_eq!(due(&mut outbox, last + 1), [next]);
    assert!(outbox.attempt(&first, &DESTINATION, last + 1).unwrap().is_none());
    assert_eq!(outbox.settle(&DESTINATION, &receipt(&first), last + 2).unwrap(), Settlement::Delivered);
}

#[test]
fn a_day_old_letter_leaves_one_notice_instead_of_demand() {
    use kuvo_peers::outbox::FailureContext;
    let run = tempfile::tempdir().unwrap();
    let mut outbox = Outbox::open(run.path()).unwrap();
    let mut sent = letter(NOW, "Where are you?");
    sent.from = Some("ses_sender".into());
    outbox.enqueue(&id("ltr_expiring"), &sent).unwrap();
    let last = NOW + 86_400_000;
    assert_eq!(outbox.due(last, true).unwrap().len(), 1);
    assert!(outbox.due(last + 1, true).unwrap().is_empty());
    for now in [last + 1, last + 2] {
        outbox.finish_failures(&[7; 32], now, |_, _| FailureContext {
            conversation: "Chat".into(), computer: "Guest".into(), tool_waiting: false,
        }).unwrap();
    }
    let pending = outbox.due(last + 2, true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].letter.to, "ses_sender");
    assert!(pending[0].letter.text.contains("24 hours"), "{}", pending[0].letter.text);
}
