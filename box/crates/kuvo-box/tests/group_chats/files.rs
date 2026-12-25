//! What you attach in a group chat, opened by its members on both computers.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::path::PathBuf;

const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\nmap";

/// What the member reads of each file: where it is, or why it isn't there.
fn attached(row: &Value) -> Vec<String> {
    let text = row["text"].as_str().unwrap();
    let page = text.split_once("Public context: ").unwrap().1;
    let page: Value = serde_json::Deserializer::from_str(page).into_iter().next().unwrap().unwrap();
    let page: ReadPage = serde_json::from_value(from_what_agents_read(page)).unwrap();
    page.messages.into_iter().flat_map(|m| m.attachments).collect()
}

fn notices(chat: &GroupChat) -> Vec<&str> {
    chat.messages.iter().filter(|m| m.kind == MessageKind::Notice).map(|m| m.text.as_str()).collect()
}

fn shared(machine: &Machine) -> Vec<PathBuf> {
    std::fs::read_dir(machine.home.path().join("attachments")).unwrap().flatten().map(|entry| entry.path())
        .filter(|path| path.file_name().unwrap().len() == 64).collect()
}

impl Machine {
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.home.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    async fn attach(&self, r: &GroupChatRef, text: &str, to: Value, files: &[&PathBuf], status: u16) -> Value {
        let files: Vec<_> = files.iter().map(|path| json!({"uri":format!("file://{}", path.display())})).collect();
        let body = json!({"groupChat":r,"operation":text,"text":text,"mentions":to,"pasted":[],"files":files});
        request(self.group_chats.clone(), self.here(), &format!("kuvo/group_chats/{}/send", r.id), Some(body), status).await
    }

    /// The member has exactly this file, in its conversation's own folder and nowhere else in it.
    fn has(&self, session: &str, said: &str, name: &str, bytes: &[u8]) {
        let folder = self.home.path().join("attachments").join(session);
        let path = PathBuf::from(said);
        assert!(path.starts_with(&folder) && path.ends_with(name), "{said}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "something else is beside it");
    }

    /// Until the other computer is heard from again.
    async fn hears(&self) {
        while timeout(Duration::from_millis(100), self.ready()).await.is_err() {
            pass(20).await;
        }
    }
}

/// A chat on Studio with Builder there and, on Atlas, Neon and the bot VPS Manager. The leader has
/// a turn, so what you send waits until it passes.
async fn chat(a: &mut Machine) -> GroupChatRef {
    let r = a.open("Can we ship?", json!([{"session":BUILD},{"session":NEON},{"bot":"bot_manager"}])).await;
    a.plan(sources()).await;
    a.joined(&r).await;
    a.take(LEAD).await;
    r
}

#[tokio::test]
async fn members_on_both_computers_open_a_file_and_a_picture() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = chat(&mut a).await;
        let (file, picture) = (a.file("Booking.pdf", b"%PDF booking"), a.file("map.png", PICTURE));
        let to = json!([{"session":BUILD},{"session":NEON},{"bot":"bot_manager"}]);
        assert_eq!(a.attach(&r, "Check this.", to, &[&file, &picture], 200).await["status"], "accepted");
        // It's what you sent, whatever becomes of yours, or is left beside it.
        for folder in shared(&a) {
            std::fs::write(folder.join(".DS_Store"), b"folder").unwrap();
        }
        std::fs::write(&file, b"changed").unwrap();
        a.call(LEAD, "group_chat_pass", json!({})).await;
        for (here, session) in [(true, BUILD), (false, NEON), (false, MANAGER)] {
            let machine = if here { &mut a } else { &mut b };
            let row = machine.take(session).await;
            let said = attached(&row);
            machine.has(session, &said[0], "Booking.pdf", b"%PDF booking");
            machine.has(session, &said[1], "map.png", PICTURE);
            // The picture goes with the message, and the note names both.
            assert_eq!(row["files"].as_array().unwrap().len(), 1, "{row}");
            // (As it's handed over: its agent reads the bytes from the copy here.)
            let (kind, bytes) = kuvo_store::message_files::inline_bytes(&row["files"][0]).expect("carried inline").unwrap();
            assert_eq!((kind, STANDARD.decode(bytes).unwrap().as_slice()), ("image/png", PICTURE));
            let note = row["text"].as_str().unwrap().split_once("<attached-files>").unwrap().1;
            assert!(said.iter().all(|path| note.contains(path)), "{note}");
            let read = machine.call(session, "group_chat_read", json!({"group_chat":r})).await;
            let ToolOutcome::Read { page } = read.outcome else { panic!() };
            assert_eq!(page.messages.into_iter().flat_map(|m| m.attachments).collect::<Vec<_>>(), said);
            machine.call(session, "group_chat_say", json!({"text":"Read it."})).await;
        }
        assert!(notices(&a.saved(&r)).is_empty());
        // Your app opens them where they are, and says elsewhere which computer that is.
        for (machine, here) in [(&a, true), (&b, false)] {
            let detail = machine.group_chats.detail(r.clone(), 0.into()).await.unwrap().borrow().clone();
            let files: Vec<_> = detail.page.clone().unwrap().messages.into_iter().filter_map(|m| m.files).flatten().collect();
            assert_eq!(files.iter().map(|f| (f.name.as_str(), f.kind.as_str(), f.computer.as_str())).collect::<Vec<_>>(),
                [("Booking.pdf", "pdf", "Studio"), ("map.png", "picture", "Studio")]);
            assert!(files.iter().all(|f| f.uri.is_some() == here && f.path.is_some() == here));
        }
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_file_comes_once_and_whole_to_a_computer_that_was_off_and_through_a_cut_connection() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
        let r = chat(&mut a).await;
        let bytes: Vec<u8> = (0..8_000_000u32).map(|n| (n % 251) as u8).collect();
        let file = a.file("Plan.key", &bytes);
        link.send_replace(false);
        a.attach(&r, "Look.", json!([{"session":NEON}]), &[&file], 200).await;
        a.call(LEAD, "group_chat_pass", json!({})).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(b.messages.try_recv().is_err());
        let given: Vec<_> = Store::new(a.home.path()).journals().unwrap().into_iter()
            .filter(|sent| matches!(sent.mail.body, MailKind::Grant { .. })).collect();
        assert_eq!(given.len(), 1);
        // It's back, and gone again with part of the file there.
        link.send_replace(true);
        let folder = b.home.path().join("attachments").join(NEON);
        let part = || {
            let folder = std::fs::read_dir(&folder).ok()?.flatten().next()?.path();
            let file = std::fs::read_dir(std::fs::read_dir(folder).ok()?.flatten().next()?.path()).ok()?.flatten().next()?;
            (file.path().extension()? == "part").then(|| file.metadata().unwrap().len())
        };
        while part().is_none_or(|len| len == 0) {
            if part().is_none() {
                pass(5).await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        link.send_replace(false);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let before = part().expect("cut before it was whole");
        assert!(before < bytes.len() as u64);
        pass(20).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(b.messages.try_recv().is_err());
        assert_eq!(part(), Some(before), "what came is kept");
        link.send_replace(true);
        let row = loop {
            match timeout(Duration::from_millis(500), b.messages.recv()).await {
                Ok(row) => break row.unwrap().1,
                Err(_) => pass(5).await,
            }
        };
        let said = attached(&row);
        b.has(NEON, &said[0], "Plan.key", &bytes);
        // The turn arrives once more: the agent isn't told again, and the file stays the one it was.
        let there = std::fs::metadata(&said[0]).unwrap().modified().unwrap();
        for sent in given {
            b.group_chats.receive(a.here(), sent.mail).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(b.messages.try_recv().is_err());
        b.has(NEON, &said[0], "Plan.key", &bytes);
        assert_eq!(std::fs::metadata(&said[0]).unwrap().modified().unwrap(), there);
        assert!(notices(&a.saved(&r)).is_empty());
        relay.abort();
    })
    .await
    .unwrap();
}

// What a member did in its copy stays, also when the same file comes under another name.
#[tokio::test]
async fn a_members_copy_stays_when_the_same_file_comes_again() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = chat(&mut a).await;
        let (first, second) = (a.file("Draft.part", b"draft"), a.file("Draft.txt", b"draft"));
        a.attach(&r, "Go on with this.", json!([{"session":NEON}]), &[&first], 200).await;
        a.call(LEAD, "group_chat_pass", json!({})).await;
        let said = attached(&b.take(NEON).await);
        std::fs::write(&said[0], b"edited").unwrap();
        a.attach(&r, "And this.", json!([{"session":NEON}]), &[&second], 200).await;
        let read = b.call(NEON, "group_chat_read", json!({"group_chat":r})).await;
        let ToolOutcome::Read { page } = read.outcome else { panic!() };
        let now: Vec<_> = page.messages.into_iter().flat_map(|m| m.attachments).collect();
        assert_eq!(now[0], said[0]);
        assert_eq!(std::fs::read(&now[0]).unwrap(), b"edited");
        assert_eq!(std::fs::read(&now[1]).unwrap(), b"draft");
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_file_that_is_gone_is_said_to_its_member_and_to_you_once() {
    timeout(LONG, async {
        let (mut a, mut b, relay) = machines().await;
        let r = chat(&mut a).await;
        let file = a.file("Booking.pdf", b"%PDF booking");
        a.attach(&r, "Look.", json!([{"session":NEON}]), &[&file], 200).await;
        for shared in shared(&a) {
            std::fs::remove_dir_all(shared).unwrap();
        }
        a.call(LEAD, "group_chat_pass", json!({})).await;
        let row = b.take(NEON).await;
        let said = attached(&row);
        assert!(said[0].starts_with("Booking.pdf can’t be opened: it was removed or changed on Studio."), "{said:?}");
        // It's still asked, with your words.
        assert!(row["text"].as_str().unwrap().contains("Look."));
        b.call(NEON, "group_chat_read", json!({"group_chat":r})).await;
        let chat = a.wait_saved(&r, |chat| !notices(chat).is_empty()).await;
        assert_eq!(notices(&chat), ["Neon couldn’t open Booking.pdf: it was removed or changed on Studio."]);
        b.call(NEON, "group_chat_say", json!({"text":"I can’t open it."})).await;
        // The leader hears of it next, and can't open it either.
        a.take(LEAD).await;
        assert_eq!(notices(&a.saved(&r)), ["Neon", "Ivy"].map(|name| format!("{name} couldn’t open Booking.pdf: it was removed or changed on Studio.")));
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_file_on_a_computer_that_is_off_comes_when_its_member_reads_again() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, b, relay) = machines_on(link.subscribe()).await;
        let r = chat(&mut a).await;
        // You write on Atlas, and it goes off before Builder on Studio gets to it.
        let file = b.file("Booking.pdf", b"%PDF booking");
        let sent = b.attach(&r, "Look.", json!([{"session":BUILD}]), &[&file], 200).await;
        assert_eq!(sent["status"], "accepted", "{sent}");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(b.attach(&r, "Look.", json!([{"session":BUILD}]), &[&file], 200).await, sent, "the same message sent again");
        link.send_replace(false);
        a.call(LEAD, "group_chat_pass", json!({})).await;
        let row = loop {
            match timeout(Duration::from_millis(50), a.messages.recv()).await {
                Ok(row) => break row.unwrap().1,
                Err(_) => pass(5).await,
            }
        };
        a.agent.start(BUILD);
        let said = attached(&row);
        assert!(said[0].starts_with("Booking.pdf can’t be opened: Atlas is off or offline."), "{said:?}");
        assert_eq!(notices(&a.saved(&r)), ["Builder couldn’t open Booking.pdf: Atlas is off or offline."]);
        link.send_replace(true);
        a.hears().await;
        let read = a.call(BUILD, "group_chat_read", json!({"group_chat":r})).await;
        let ToolOutcome::Read { page } = read.outcome else { panic!() };
        let said: Vec<_> = page.messages.into_iter().flat_map(|m| m.attachments).collect();
        a.has(BUILD, &said[0], "Booking.pdf", b"%PDF booking");
        assert_eq!(notices(&a.saved(&r))[1..], ["Builder has Booking.pdf now."]);
        assert_eq!(a.saved(&r).messages.iter().filter(|m| m.text == "Look.").count(), 1);
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_message_whose_file_cant_go_isnt_sent() {
    timeout(LIMIT, async {
        let a = Machine::single().await;
        let r = a.create().await;
        let big = a.file("Film.mov", b"");
        std::fs::File::options().write(true).open(&big).unwrap().set_len(50 * 1024 * 1024 + 1).unwrap();
        for (file, why) in [(big, "“Film.mov” is over 50 MB"), (a.home.path().join("Lost.pdf"), "“Lost.pdf” couldn’t be read")] {
            let said = a.attach(&r, "Look.", json!([]), &[&file], 400).await;
            assert!(said["message"].as_str().unwrap().starts_with(why), "{said}");
        }
        assert!(a.saved(&r).messages.is_empty());
        // A file is enough of a message.
        let body = json!({"groupChat":r,"operation":"file","text":"","files":[{"uri":"data:application/pdf;base64,JVBERg==","name":"Booking.pdf"}]});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/send", r.id), Some(body), 200).await;
        assert_eq!(a.saved(&r).purpose.as_deref(), Some("Booking.pdf"));
    })
    .await
    .unwrap();
}

// An agent's answer is never refused for its length: everyone reads its beginning and has all of it.
#[tokio::test]
async fn a_long_answer_is_cut_and_comes_whole_as_a_file_and_a_long_message_isnt_sent() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = chat(&mut a).await;
        a.send(&r, "What did you find?", json!([{"session":BUILD},{"session":NEON}])).await;
        a.call(LEAD, "group_chat_pass", json!({})).await;
        let answer = "“Found” a line.\n".repeat(20_000);
        a.take(BUILD).await;
        a.call(BUILD, "group_chat_say", json!({"text":answer})).await;
        // One on another computer reads all of it, and its own long answer arrives the same way.
        b.take(NEON).await;
        // (So long a message is a page of its own.)
        let (mut said, mut after, mut more) = (vec![], 0, true);
        while more {
            let read = b.call(NEON, "group_chat_read", json!({"group_chat":r,"after":after})).await;
            let ToolOutcome::Read { page } = read.outcome else { panic!() };
            assert!(page.through > after);
            (after, more) = (page.through, page.more);
            said.extend(page.messages.into_iter().flat_map(|m| m.attachments));
        }
        assert_eq!(said.len(), 1, "{said:?}");
        b.has(NEON, &said[0], "Whole answer.md", answer.as_bytes());
        b.call(NEON, "group_chat_say", json!({"text":answer.replace("Found", "Lost")})).await;
        for (machine, whole) in [(&a, "the file below."), (&b, "“Whole answer.md” on Studio.")] {
            let (mut shown, mut after, mut more) = (vec![], 0, true);
            while more {
                let page = machine.group_chats.detail(r.clone(), after.into()).await.unwrap().borrow().page.clone().unwrap();
                (after, more) = (page.through.as_u64().unwrap(), page.more);
                shown.extend(page.messages.into_iter().filter(|m| m.files.is_some()));
            }
            assert_eq!(shown.len(), 2);
            for shown in shown {
                assert!(serde_json::to_vec(&shown.text).unwrap().len() <= 256 * 1024);
                assert!(shown.text.ends_with(&format!("line.\n\nThis is only the beginning. The whole answer is in {whole}")), "{}", shown.text.lines().last().unwrap());
            }
        }
        let before = a.saved(&r).messages.len();
        for machine in [&a, &b] {
            let said = machine.attach(&r, &answer, json!([]), &[], 400).await;
            assert_eq!(said["message"], "This message is too long for a group chat. Attach it as a file.");
        }
        assert_eq!(a.saved(&r).messages.len(), before);
        relay.abort();
    })
    .await
    .unwrap();
}

// Nothing is lost with an older Kuvo: it reads where the file is, and you hear that it can't open it.
#[tokio::test]
async fn an_older_kuvo_gets_the_message_and_where_its_file_is() {
    timeout(LIMIT, async {
        let (mut a, one) = Machine::boot(tempfile::tempdir().unwrap(), true, true).await;
        let (mut b, two) = Machine::boot_as(tempfile::tempdir().unwrap(), false, true, 2).await;
        let relay = forward(one.unwrap(), two.unwrap());
        tokio::join!(a.ready(), b.ready());
        let r = chat(&mut a).await;
        let file = a.file("Booking.pdf", b"%PDF booking");
        a.attach(&r, "Look.", json!([{"session":NEON}]), &[&file], 200).await;
        a.call(LEAD, "group_chat_pass", json!({})).await;
        let row = b.take(NEON).await;
        assert!(row["text"].as_str().unwrap().contains(r"Look.\nBooking.pdf is on Studio."), "{row}");
        assert_eq!(notices(&a.saved(&r)), ["Neon couldn’t open Booking.pdf: Atlas needs a newer Kuvo."]);
        let detail = b.group_chats.detail(r.clone(), 0.into()).await.unwrap().borrow().clone();
        let mine = detail.page.clone().unwrap().messages.into_iter().find(|m| m.kind == MessageKind::User).unwrap();
        assert_eq!((mine.text.as_str(), mine.files), ("Look.\nBooking.pdf is on Studio.", None));
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_group_chat_on_an_older_kuvo_takes_the_message_in_words() {
    timeout(LIMIT, async {
        let (mut a, one) = Machine::boot_as(tempfile::tempdir().unwrap(), true, true, 2).await;
        let (mut b, two) = Machine::boot(tempfile::tempdir().unwrap(), false, true).await;
        let relay = forward(one.unwrap(), two.unwrap());
        tokio::join!(a.ready(), b.ready());
        let r = chat(&mut a).await;
        let file = b.file("Booking.pdf", b"%PDF booking");
        assert_eq!(b.attach(&r, "Look.", json!([{"session":NEON}]), &[&file], 200).await["status"], "accepted");
        a.call(LEAD, "group_chat_pass", json!({})).await;
        b.take(NEON).await;
        let saved = a.saved(&r);
        assert!(saved.messages.iter().all(|m| m.files.is_empty()));
        assert!(saved.messages.iter().any(|m| m.text == "Look.\nBooking.pdf is on Atlas."), "{:?}", saved.messages);
        relay.abort();
    })
    .await
    .unwrap();
}
