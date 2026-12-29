//! Durable ordinary letters and notes. Resolve ownership again for each send
//! and immediately before placing an incoming prompt on a local session.
pub(crate) mod homes;
mod answers;

use kuvo_os::timer_fires::{self, Timer};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use kuvo_engine::{
    AgentMove, Engine, LetterDelivery, LetterPrompt, LetterText, LetterTiming, MoveEngineError,
    TranscriptError, TranscriptScope,
};
use kuvo_store::{
    files,
    locks::tool_limits,
};
use kuvo_wire::{
    keys::{decode_exact, encode},
    mail::Envelope,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{broadcast, watch},
    task::{JoinHandle, JoinSet},
    time::{self, Instant},
};
use tokio_util::sync::CancellationToken;

use crate::{
    calls::Calls,
    directory::{Announcement, ComputerKey},
    moves::{is_mac, plain_name},
    outbox::{
        Delivered, Delivery, FailureContext, Id, IncomingLetter, LETTER_PART, LETTER_PARTS,
        Letter, Outbox, Pending, Receipts,
    },
    parts::PeerMailParts,
    ownership::Handle,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
};

const MOVED: &str = "It's moving to another computer: it comes again once it's there.";
const LIMIT: u64 = 600_000;
const ANSWER_TEXT: usize = 8000;
const READ_BY_MAIL: usize = 20_000;
const INTRODUCING_FOR: Duration = Duration::from_secs(60);
const PUBLISHING_FOR: Duration = Duration::from_secs(2);
/// When a letter's answer is first read: a moment for its turn to begin.
const FIRST_READ: Duration = Duration::from_secs(6);

pub fn start(
    reader: Reader,
    relay: RelayHandle,
    engine: Engine,
    ownership: Handle,
) -> io::Result<JoinHandle<()>> {
    let events = relay
        .subscribe()
        .ok_or_else(|| io::Error::other("The resident relay stopped"))?;
    files::create_private_dirs(&reader.run.join("outbox/sending"))?;
    let post = Letters {
        reader,
        relay,
        engine,
        ownership,
        outbox: None,
        receipts: None,
        answers: JoinSet::new(),
        active_answers: HashSet::new(),
        introductions: HashMap::new(),
        asked: HashSet::new(),
        homes: Default::default(),
        incoming_lists: Incoming::default(),
        parts: PeerMailParts::default(),
    };
    Ok(tokio::spawn(post.run(events)))
}

/// An announcement that came and isn't published yet.
struct Announced {
    at: i64,
    /// The conversations it names. None: only what changed in it came.
    names: Option<HashSet<String>>,
}

#[derive(Default)]
struct Incoming(HashMap<ComputerKey, Announced>);

impl Incoming {
    fn note(&mut self, view: &View, key: ComputerKey, envelope: &Envelope, now: i64) {
        self.0.retain(|key, entry| {
            view.roster.member(key).is_some()
                && view.announced.get(&encode(key)).map_or(0, |list| list.at) < entry.at
        });
        let Some(peer) = view.roster.member(&key) else { return };
        let whole = envelope.0.get("agents").cloned()
            .and_then(|agents| Announcement::received(agents, peer, now))
            .map(|agents| Announced { at: agents.at, names: Some(agents.list.into_iter().map(|agent| agent.session).collect()) });
        let changed = || Some(Announced { at: envelope.0.get("agentsDelta")?["at"].as_i64()?, names: None });
        if let Some(agents) = whole.or_else(changed)
            && agents.at > view.announced.get(&encode(&key)).map_or(0, |entry| entry.at)
            && self.0.get(&key).is_none_or(|seen| agents.at > seen.at)
        {
            self.0.insert(key, agents);
        }
    }

    /// The announcement a letter from `sender` there waits for: the one before it, where that can
    /// say who sent it or that its computer is no longer trying out an update.
    fn before(&self, view: &View, key: &ComputerKey, sender: Option<&str>) -> Option<i64> {
        let list = self.0.get(key)?;
        (!view.work_admitted(&encode(key))
            || sender.is_some_and(|sender| list.names.as_ref().is_none_or(|names| names.contains(sender))))
            .then_some(list.at)
    }
}

struct Letters {
    reader: Reader,
    relay: RelayHandle,
    engine: Engine,
    ownership: Handle,
    outbox: Option<Outbox>,
    receipts: Option<Receipts>,
    answers: JoinSet<(Id, io::Result<AnswerProgress>)>,
    active_answers: HashSet<Id>,
    introductions: HashMap<Id, Introduction>,
    asked: HashSet<Id>,
    homes: homes::Unsaved,
    incoming_lists: Incoming,
    /// Letters coming in parts, each computer's apart.
    parts: PeerMailParts,
}

struct Introduction {
    since: Instant,
    wait_for_list: Option<bool>,
}

struct ReadFailure {
    message: String,
    retry: bool,
}

#[derive(Deserialize)]
struct Note {
    from: String,
    words: String,
    delivery: NoteDelivery,
    line: Option<String>,
    about: Option<Value>,
    #[serde(rename = "askTurn")]
    ask_turn: Option<String>,
    #[serde(rename = "sendResult")]
    send_result: Option<kuvo_engine::SendResult>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum NoteDelivery {
    Queue,
    Steer,
}

#[derive(Deserialize)]
struct ToolReply {
    #[serde(default)]
    read: bool,
    text: Option<String>,
    to: Option<String>,
    from: Option<String>,
    name: Option<String>,
}

// A tool writes its letter and then its wait/give-up marker in separate operations. Coalesce
// that short cluster before delivering it, rather than racing the sibling file's writer.
fn schedule_letters(next: &mut Option<Instant>) {
    if next.is_none() {
        *next = Some(Instant::now() + Duration::from_millis(150));
    }
}

impl Letters {
    async fn run(mut self, mut events: broadcast::Receiver<Arc<RelayEvent>>) {
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        let run = self.reader.run.clone();
        files.set_targets(
            Vec::new(),
            vec![
                (run.join("outbox/sending"), false),
                (run.join("replies"), false),
                (run.join("moves"), false),
            ],
        );
        let mut scheduled = Some(Instant::now());
        loop {
            // Only outstanding letters or unrecovered replies have a retry/expiry deadline. (Calls
            // and group mail, in the same folder, have their own.)
            let others = |path: &std::path::Path| {
                path.file_stem().and_then(|name| name.to_str())
                    .is_some_and(|stem| self.outbox.as_ref().is_some_and(|outbox| outbox.is_others(stem)))
            };
            let outstanding = [
                ("outbox/sending", &["json", "failed"][..]),
                ("outbox/answers-owed", &["json"][..]),
                ("replies", &["json", "gaveup", "answer-stage", "forwarding"][..]),
            ]
            .iter()
            .any(|(folder, extensions)| {
                std::fs::read_dir(run.join(folder))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|entry| {
                        let path = entry.path();
                        path.extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| extensions.contains(&ext))
                            && !(*folder == "outbox/sending" && others(&path))
                    })
            });
            let result = tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => match event.as_ref() {
                        RelayEvent::Mail { key, envelope, .. } => self.receive(*key, envelope).await,
                        RelayEvent::Connected(_) => { self.asked.clear(); schedule_letters(&mut scheduled); Ok(()) },
                        _ => Ok(()),
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => { schedule_letters(&mut scheduled); Ok(()) },
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                result = self.answers.join_next(), if !self.answers.is_empty() => {
                    match result {
                        Some(Ok((id, text))) => { schedule_letters(&mut scheduled); self.answer_ready(&id, text) },
                        Some(Err(error)) => Err(io::Error::other(error)),
                        _ => Ok(()),
                    }
                }
                _ = files.changed() => { schedule_letters(&mut scheduled); Ok(()) },
                changed = self.reader.changed_or_agents_told() => if changed.is_err() { return } else { schedule_letters(&mut scheduled); Ok(()) },
                _ = async { match scheduled { Some(at) => timer_fires::sleep_until(Timer::LettersRetry, at).await, None => std::future::pending().await } } => {
                    scheduled = None;
                    self.send_due().await
                },
                _ = timer_fires::sleep(Timer::LettersRetry, Duration::from_secs(3)), if outstanding && scheduled.is_none() => self.send_due().await,
            };
            if let Err(error) = result {
                eprintln!("Keeping letters: {error}");
            }
        }
    }

    fn open_outbox(&mut self) -> io::Result<Option<&mut Outbox>> {
        if self.outbox.is_none()
            && std::fs::read_dir(self.reader.run.join("outbox/sending"))?
                .next()
                .transpose()?
                .is_some()
        {
            self.outbox()?;
        }
        Ok(self.outbox.as_mut())
    }

    fn outbox(&mut self) -> io::Result<&mut Outbox> {
        if self.outbox.is_none() {
            self.outbox = Some(Outbox::open(&self.reader.run).map_err(io::Error::other)?);
        }
        Ok(self.outbox.as_mut().expect("opened outbox"))
    }

    fn receipts(&mut self) -> io::Result<&mut Receipts> {
        if self.receipts.is_none() {
            self.receipts = Some(Receipts::open(&self.reader.run).map_err(io::Error::other)?);
        }
        Ok(self.receipts.as_mut().expect("opened receipts for letters"))
    }

    fn leave_answer(&mut self, id: &Id, mut letter: Letter) -> io::Result<()> {
        letter.at = Some(self.reader.now().max(0) as u64);
        self.outbox()?
            .enqueue(id, &letter)
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn answer_ready(&mut self, id: &Id, result: io::Result<AnswerProgress>) -> io::Result<()> {
        self.active_answers.remove(id);
        let Some(mut duty) = answers::duty(&self.reader.run, id)? else { return Ok(()) };
        // Keep the immutable obligation until the stable reply has been admitted
        // by the durable spool. A transcript read error is not an empty answer.
        match result? {
            AnswerProgress::Finished(Some(text)) => {
                duty.reply = Some(text);
                answers::owe(&self.reader.run, &duty)?;
            }
            AnswerProgress::Finished(None) => {
                answers::settled(&self.reader.run, id, &duty.peer, self.reader.now().max(0) as u64, None)?;
            }
            AnswerProgress::Pending => {}
        }
        Ok(())
    }

    fn resume_answers(&mut self) -> io::Result<()> {
        let run = self.reader.run.clone();
        let now = self.reader.now().max(0) as u64;
        let duties = match answers::owed(&run) {
            Ok(duties) => duties,
            Err(error) => {
                eprintln!("Kuvo could not read promised answers: {error}");
                return Ok(());
            }
        };
        for duty in duties {
            if duty.reply.is_some() {
                let spool = (|| -> io::Result<()> {
                    let (id, mut reply) = duty.letter()?;
                    // The usual outbox delivery window begins when the answer is
                    // spooled, not while the box is offline or the turn is running.
                    reply.at = Some(now);
                    self.outbox()?.enqueue(&id, &reply).map_err(io::Error::other)?;
                    answers::settled(&run, &duty.id, &duty.peer, now, None)
                })();
                if let Err(error) = spool {
                    eprintln!("Kuvo could not spool answer {}: {error}", duty.id.as_str());
                }
            } else if !self.active_answers.contains(&duty.id)
                && let Some(engine) = self.engine.agent_move()
            {
                let id = duty.id.clone();
                self.active_answers.insert(id.clone());
                self.answers.spawn(async move {
                    let answer = wait_for_answer(engine, duty.session, duty.prompt).await;
                    (id, answer)
                });
            }
        }
        Ok(())
    }

    async fn send_due(&mut self) -> io::Result<()> {
        let view = self.reader.view();
        let wall = self.reader.now();
        let now = wall.max(0) as u64;
        let run = self.reader.run.clone();
        self.homes.save(&run);
        if let Err(error) = homes::learn_moves(&run, &view, wall) {
            eprintln!("Remembering moved conversations: {error}");
        }
        self.resume_answers()?;
        // A staged answer may be the only remaining work in the outbox.
        if run.join("replies").try_exists()? {
            self.outbox()?.finish_answers().map_err(io::Error::other)?;
        }
        self.recover_replies(&view, now)?;
        let Some(outbox) = self.open_outbox()? else {
            return Ok(());
        };
        if let Some(here) = view.roster.here {
            outbox
                .finish_failures(&here, now, |id, letter| {
                    failure_context(&view, &run, here, id, letter, now)
                })
                .map_err(io::Error::other)?;
        }
        let pending = outbox.fronts(now, true).map_err(io::Error::other)?;
        let due: HashSet<_> = pending.iter().map(|each| &each.id).collect();
        self.introductions.retain(|id, _| due.contains(id));
        self.asked.retain(|id| due.contains(id));
        let homes = if pending.iter().any(|each| each.letter.note.is_some()) {
            homes::read(&run)?
        } else {
            Default::default()
        };
        let mut demanded = std::collections::BTreeMap::new();
        for each in pending {
            if each.letter.confirming(now) {
                self.check_receipt(&view, &each, now).await?;
                continue;
            }
            let Ok(scope) = self.ownership.scope(&each.letter.to, None) else {
                continue;
            };
            if scope.letter_held {
                continue;
            }
            let owner = scope.owner;
            let learned = homes.get(&each.letter.to).filter(|home| {
                each.letter.note.is_some()
                    && !owner.as_ref().is_some_and(|owner| owner.local)
                    && scope
                        .letter_home
                        .is_none_or(|(_, at)| at.is_some_and(|at| home.newer_than(at)))
            });
            let retained = learned
                .and_then(homes::Home::key)
                .filter(|key| Some(*key) == view.roster.here || view.roster.member(key).is_some());
            let known = retained
                .or_else(|| scope.letter_home.map(|(key, _)| key))
                .or_else(|| owner.and_then(|owner| owner.key));
            let key = known.or_else(|| each.letter.peer.as_deref().and_then(decode_exact));
            let Some(key) = key else {
                continue;
            };
            let here = view.roster.here == Some(key);
            // The letter driver starts before the resident attaches its
            // agent store. A local note already on disk must not spend a
            // retry interval on that startup gap. The first local session
            // publication wakes this driver once the source is attached.
            if here && self.engine.agent_source().is_none() {
                continue;
            }
            let host = (!here)
                .then(|| view.roster.member(&key).and_then(|peer| peer.host()))
                .flatten();
            // The pending message itself is the demand, including after a
            // restart or an upgrade. A receipt, read or notice never is.
            if !here && view.on_standby(&key, wall) {
                if view.relay_connected && host.is_some() && let Some(at) = each.newest {
                    let newest = demanded.entry(key).or_insert(0);
                    *newest = at.max(*newest);
                }
                continue;
            }
            if !here
                && (!view.relay_connected
                    || host.is_none()
                    || view.wakes_by_itself(&key) && view.confirmed_announcement(&encode(&key)).is_none()
                    || !view.work_admitted(&encode(&key))
                    || !self.reader.work_announced_to(&key))
            {
                continue;
            }
            if !self.outbox()?.can_try(&each.id, now) {
                continue;
            }
            if !here && !self.introduced(&key, &each).await {
                continue;
            }
            let Some(outgoing) = self
                .outbox
                .as_mut()
                .expect("opened outbox")
                .attempt(&each.id, &key, now)
                .map_err(io::Error::other)?
            else {
                continue;
            };
            if let Some(host) = host {
                // (Whole, in parts, only to a computer that says it puts them together.)
                let parts = view.advertises(&key, LETTER_PARTS);
                let mails = match outgoing.mails(parts) {
                    Ok(mails) => mails,
                    Err(error) => {
                        eprintln!("Sending letter {}: {error}", each.id.as_str());
                        continue;
                    }
                };
                let sent = {
                    let mut sent = true;
                    for mail in mails {
                        if self.relay.sender.mail(host.clone(), mail).await.is_err() {
                            self.outbox
                                .as_mut()
                                .expect("opened outbox")
                                .cancel_try(&each.id);
                            sent = false;
                            break;
                        }
                    }
                    sent
                };
                if sent
                    && outgoing.cuts(parts)
                    && let Some(here) = view.roster.here
                    && let Err(error) = tell_sender_sent_in_part(
                        self.outbox.as_mut().expect("opened outbox"),
                        &view,
                        &run,
                        here,
                        &each.id,
                        &each.letter,
                        Some(&key),
                        now,
                    )
                {
                    eprintln!(
                        "Could not tell the sender of {} it was sent only in part: {error}",
                        each.id.as_str()
                    );
                }
            } else if let Some(letter) = outgoing.letter() {
                let receipt = self.take(&view, key, letter).await?;
                if let Some(receipt) = receipt {
                    self.outbox
                        .as_mut()
                        .expect("opened outbox")
                        .settle(&key, &receipt, now)
                        .map_err(io::Error::other)?;
                }
            }
        }
        for (key, newest) in demanded {
            self.ownership.start_for_letter(key, newest);
        }
        Ok(())
    }

    /// A late receipt belongs to the computer that took the letter,
    /// even after a move. Ask once per connection, without waking it.
    async fn check_receipt(&mut self, view: &View, each: &Pending, now: u64) -> io::Result<()> {
        let Some(here) = view.roster.here else { return Ok(()) };
        let context = failure_context(view, &self.reader.run, here, &each.id, &each.letter, now);
        if !self.outbox()?.unconfirmed(&here, now, each, context).map_err(io::Error::other)? {
            return Ok(());
        }
        let Some(key) = each.letter.sent_to.as_deref().and_then(decode_exact) else { return Ok(()) };
        if key == here {
            if self.receipts()?.seen(&each.id, now).map_err(io::Error::other)? {
                self.outbox()?.settle(&key, &delivered(each.id.clone()), now).map_err(io::Error::other)?;
            }
            return Ok(());
        }
        if !view.relay_connected || view.away(&key) || view.on_standby(&key, now as i64) {
            self.asked.remove(&each.id);
        } else if !self.asked.contains(&each.id)
            && view.confirmed_announcement(&encode(&key)).is_some()
            && view.work_admitted(&encode(&key))
            && let Some(host) = view.roster.member(&key).and_then(|peer| peer.host())
            && self.relay.sender.mail(host, receipt_question(&each.id, now)).await.is_ok()
        {
            self.asked.insert(each.id.clone());
        }
        Ok(())
    }

    async fn introduced(&mut self, peer: &ComputerKey, pending: &Pending) -> bool {
        // A transcript reply belongs to an authenticated request. Its reader
        // already knows the conversation, including one that is archived.
        if pending.letter.answers.is_some() && pending.letter.read.is_some() {
            return true;
        }
        let Some(sender) = pending
            .letter
            .from
            .as_deref()
            .filter(|sender| !sender.is_empty())
        else {
            return true;
        };
        let sent = self.reader.agent_sent_to(peer, sender);
        if sent == Some(true) {
            return true;
        }
        // Before the agent store is attached, a missing lookup is not proof
        // that the sender is unknown. Wait for the first real inventory.
        if self.engine.agent_source().is_none() {
            return false;
        }
        let introduction = self
            .introductions
            .entry(pending.id.clone())
            .or_insert_with(|| Introduction {
                since: Instant::now(),
                wait_for_list: None,
            });
        if introduction.since.elapsed() >= INTRODUCING_FOR {
            return true;
        }
        // An older list can omit a newly created root while the engine has
        // it already. Check once before treating a missing name as unknown.
        if introduction.wait_for_list.is_none() {
            let fresh = time::timeout(Duration::from_secs(10), async {
                self.engine.letter_lookup(sender).await
            })
            .await;
            if let Ok(Ok(Some(info))) = &fresh
                && let Some(imported) = info
                    .pointer("/metadata/kuvo.moveImport")
                    .and_then(Value::as_str)
                && crate::moves::receipt::Receipts::open(&self.reader.run)
                    .introduced_by_move(sender, peer, imported)
                    .unwrap_or(false)
            {
                return true;
            }
            let now = self.reader.now().max(0) as u64;
            let recent = |at| now.saturating_sub(at) < INTRODUCING_FOR.as_millis() as u64;
            introduction.wait_for_list = Some(match fresh {
                Ok(Ok(Some(info))) => {
                    !archived(&info)
                        && info["parentID"].is_null()
                        && !kuvo_engine::old_seat::is(&info)
                        && info["title"]
                            .as_str()
                            .is_some_and(|title| !title.trim().is_empty())
                        && info
                            .pointer("/time/created")
                            .and_then(Value::as_u64)
                            .is_some_and(recent)
                }
                Ok(Ok(None) | Err(MoveEngineError::InvalidTree)) => false,
                // The engine may still be opening its session list. An error
                // doesn't establish that a newly queued message has no sender.
                _ => pending.letter.at.is_some_and(recent),
            });
        }
        sent == Some(false) && introduction.wait_for_list == Some(false)
    }

    fn recover_replies(&mut self, view: &View, now: u64) -> io::Result<()> {
        let replies = self.reader.run.join("replies");
        let entries = match std::fs::read_dir(&replies) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let mut path = entry?.path();
            let extension = path.extension().and_then(|ext| ext.to_str());
            if !matches!(extension, Some("json" | "gaveup" | "forwarding")) {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|id| Id::try_from(id.to_owned()).ok())
            else {
                continue;
            };
            if extension == Some("gaveup") {
                self.give_up(&id, &path)?;
                continue;
            }
            let forwarding = extension == Some("forwarding");
            // A tool can resume after its heartbeat went stale. Claim the
            // answer under the same lock it uses before reading the reply.
            let claim = path.with_extension("consume.lock");
            let _claim = match kuvo_store::locks::try_file_lock(&claim) {
                Ok(lock) => lock,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(error) => return Err(error),
            };
            if !forwarding && tool_alive(&self.reader.run, &id, now) {
                continue;
            }
            let Some(bytes) = files::read(&path)? else {
                continue;
            };
            files::seal_file(&path)?;
            let Ok(reply) = serde_json::from_slice::<ToolReply>(&bytes) else {
                continue;
            };
            if !reply.read {
                let (Some(to), Some(words)) = (reply.to, reply.text) else {
                    continue;
                };
                let Ok(scope) = self.ownership.scope(&to, None) else {
                    continue;
                };
                if scope.letter_held {
                    continue;
                }
                let name = reply.name.as_deref().unwrap_or("another agent");
                let from = reply.from.as_deref().unwrap_or("unknown");
                let delivery = Id::try_from(format!(
                    "ltr_{}",
                    &encode(&Sha256::digest(format!("{} left answer", id.as_str())))[..22]
                ))
                .map_err(io::Error::other)?;
                // Once claimed for fallback, a waking tool cannot consume the
                // same answer even if enqueue's durability barrier fails.
                if !forwarding {
                    let claimed = path.with_extension("forwarding");
                    if claimed.try_exists()? {
                        return Err(io::Error::other("Conflicting answer copy"));
                    }
                    files::replace_synced(&path, &claimed)?;
                    path = claimed;
                }
                // This stable ID survives a restart between enqueuing the note
                // and retiring the claimed answer.
                self.leave_answer(
                    &delivery,
                    Letter {
                        to,
                        text: letter_prompt(name, from, &words, false),
                        from: None,
                        at: None,
                        peer: view.roster.here.map(|key| encode(&key)),
                        sent_to: None,
                        wait: false,
                        answers: None,
                        read: None,
                        note: json!({"from":name, "words":words, "delivery":"steer"})
                            .as_object()
                            .cloned(),
                        refused: false,
                        other: Default::default(),
                    },
                )?;
            }
            files::remove_file_synced(&path)?;
            let gave_up = path.with_extension("gaveup");
            if gave_up.try_exists()? {
                self.give_up(&id, &gave_up)?;
            }
        }
        Ok(())
    }

    fn give_up(&mut self, id: &Id, marker: &Path) -> io::Result<()> {
        if self.outbox()?.give_up(id).map_err(io::Error::other)? {
            files::remove_file_synced(&marker.with_extension("alive"))?;
            files::remove_file_synced(marker)?;
        }
        Ok(())
    }

    async fn receive(&mut self, key: ComputerKey, envelope: &Envelope) -> io::Result<()> {
        let view = self.reader.view();
        if view.roster.member(&key).is_none() {
            return Ok(());
        }
        let key_text = encode(&key);
        self.incoming_lists.note(&view, key, envelope, self.reader.now());
        let now = self.reader.now().max(0) as u64;
        if let Some(delivered) = envelope_field::<Delivered>(envelope, "delivered")
            && let Some(outbox) = self.open_outbox()?
        {
            outbox
                .settle(&key, &delivered, now)
                .map_err(io::Error::other)?;
        }
        if let Some(id) = envelope_field::<Id>(envelope, "letterReceipt")
            && view.work_admitted(&key_text)
            && let Some(host) = view.roster.member(&key).and_then(|peer| peer.host())
        {
            let receipt = answers::receipt(&self.reader.run, &id, &key)?;
            if let Some(answer) = receipt.or(self.receipts()?.seen(&id, now).map_err(io::Error::other)?.then(|| delivered(id))) {
                let _ = self.relay.sender.mail(host, answer.envelope(now)).await;
            }
            return Ok(());
        }
        let letter = if let Some(part) = envelope.0.get(LETTER_PART) {
            self.parts.retain(|sender| {
                view.roster.members.iter().any(|member| encode(&member.key) == sender)
            });
            // (Its id is on each part: parts of another letter never finish this one.)
            let Some((whole, Some(id))) = self.parts.take_part(&key_text, part) else {
                return Ok(());
            };
            match serde_json::from_value::<IncomingLetter>(whole) {
                Ok(letter) if letter.id.as_str() == id => letter,
                _ => return Ok(()),
            }
        } else if let Some(letter) = envelope_field::<IncomingLetter>(envelope, "letter") {
            letter
        } else {
            return Ok(());
        };
        // Both actors see authenticated mail in relay order. If the preceding list
        // named this sender, give the directory time to publish that precise list.
        let view = match self.incoming_lists.before(&view, &key, letter.letter.from.as_deref()) {
            Some(at) => {
                let view = self.after_announcement(&key_text, at).await;
                // (Not published in that time, as when a change didn't fit what's here: the letters
                // behind this one don't each wait for it again.)
                if view.announced.get(&key_text).is_none_or(|list| list.at < at) { self.incoming_lists.0.remove(&key); }
                view
            }
            None => view,
        };
        if view.work_admitted(&key_text)
            && let Some(host) = view.roster.member(&key).and_then(|peer| peer.host())
            && let Some(reply) = self.take(&view, key, letter).await?
        {
            let _ = self.relay.sender.mail(host, reply.envelope(now)).await;
        }
        Ok(())
    }

    async fn after_announcement(&mut self, key: &str, at: i64) -> Arc<View> {
        let _ = time::timeout(PUBLISHING_FOR, async {
            while self
                .reader
                .view()
                .announced
                .get(key)
                .is_none_or(|list| list.at < at)
            {
                self.reader.changed().await?;
            }
            Ok::<(), watch::error::RecvError>(())
        })
        .await;
        self.reader.view()
    }

    async fn take(
        &mut self,
        view: &View,
        key: ComputerKey,
        mut envelope: IncomingLetter,
    ) -> io::Result<Option<Delivered>> {
        let now = self.reader.now().max(0) as u64;
        // Remote work calls and peer mail own their own dispatch and receipts.
        if envelope.letter.other.contains_key("call")
            || envelope.letter.other.contains_key(crate::parts::PEER_MAIL)
        {
            return Ok(None);
        }
        let note = envelope
            .letter
            .note
            .clone()
            .and_then(|fields| serde_json::from_value::<Note>(fields.into()).ok())
            .filter(|note| {
                !note.from.trim().is_empty()
                    && note
                        .line
                        .as_deref()
                        .is_none_or(|line| !line.trim().is_empty())
            });
        if note.is_none() {
            envelope.letter.note = None;
        }
        // A delayed replay can be outside the delivery window even though
        // its first copy was accepted in time.
        let id = &envelope.id;
        if let Some(receipt) = answers::receipt(&self.reader.run, id, &key)? {
            self.receipts()?.accepted(id, note.is_some(), now).map_err(io::Error::other)?;
            return Ok(Some(receipt));
        }
        if let Some(receipt) = prior_or_refused(self.receipts()?, &envelope, now)? {
            return Ok(Some(receipt));
        }
        let IncomingLetter { id, letter } = envelope;
        if let Some(answered) = &letter.answers
            && letter.read.as_ref().is_some_and(|read| read.get("askTurn") == Some(&Value::Bool(true)))
        {
            self.engine.ask_turn(encode(&key), answered.as_str().to_owned(),
                kuvo_engine::AskTurn::Ended { blocked: letter.text == "blocked" }).await?;
            self.receipts()?.accepted(&id, false, now).map_err(io::Error::other)?;
            return Ok(Some(delivered(id)));
        }
        if let Some(answered) = &letter.answers
            && (self
                .accept_answer(view, key, &letter, answered, &id, now)
                .await?
                || letter.read.is_some())
        {
            self.receipts()?
                .accepted(&id, note.is_some(), now)
                .map_err(io::Error::other)?;
            return Ok(Some(delivered(id)));
        }
        if letter.read.is_some() {
            return self.read_transcript(key, id, letter, now).await.map(Some);
        }
        let scope = self
            .ownership
            .scope(&letter.to, None)
            .map_err(io::Error::other)?;
        let place = scope.owner;
        if scope.held || place.as_ref().is_some_and(|owner| !owner.local) {
            let lives = note
                .as_ref()
                .and_then(|_| place.filter(|owner| !owner.local))
                .and_then(|owner| owner.key)
                .map(|key| encode(&key));
            return Ok(Some(refused(id, MOVED, true, lives)));
        }
        let envelope = IncomingLetter { id, letter };
        match Calls::open(&self.reader.run).asked(key, &envelope).await {
            Ok(None) => {}
            Ok(Some(_)) => return Ok(None),
            // (Not known yet: it's sent again.)
            Err(error) => {
                eprintln!("Kuvo could not check whose answer a message is: {error}");
                return Ok(None);
            }
        }
        let IncomingLetter { id, letter } = envelope;
        let session = match self.engine.letter_lookup(&letter.to).await {
            Ok(Some(session)) => session,
            Ok(None) => {
                if note.is_some()
                    && let Some(home) = homes::read(&self.reader.run)?
                        .get(&letter.to)
                        .and_then(homes::Home::key)
                        .filter(|key| view.roster.member(key).is_some())
                {
                    return Ok(Some(refused(
                        id,
                        "It lives on another computer now: it comes again there.",
                        true,
                        Some(encode(&home)),
                    )));
                }
                return Ok(Some(refused(
                    id,
                    "Its coding agents aren't running yet.",
                    true,
                    None,
                )));
            }
            Err(error) => {
                return Ok(Some(refused(
                    id,
                    &format!("It didn't reach it: {error}"),
                    true,
                    None,
                )));
            }
        };
        let child = session["parentID"].as_str().is_some();
        let seat = kuvo_engine::old_seat::is(&session);
        let archived = archived(&session);
        if archived && !child && !seat && note.is_some() {
            return Ok(Some(refused(
                id,
                "It's archived: it comes again once it's brought back.",
                true,
                None,
            )));
        }
        if archived || child || seat {
            return Ok(Some(refused(
                id,
                "That conversation doesn't take messages.",
                false,
                None,
            )));
        }
        if note.is_none() && view.roster.here != Some(key) {
            let agents = view.announced_agents();
            if !agents.is_empty() && !agents.iter().any(|agent| agent.session == letter.to) {
                let here = view.roster.local();
                let arrived = crate::moves::recently_arrived(
                    &self.reader.run,
                    &letter.to,
                    &here.id,
                    self.reader.now(),
                )
                .map_err(io::Error::other)?;
                if !arrived {
                    let under = match letter.from.as_deref() {
                        Some(lead) => started_under(&self.engine, &session, lead).await,
                        None => Ok(false),
                    };
                    match under {
                        Ok(true) => {}
                        // (Just started, its list still the one it kept: one that came since
                        // isn't in it yet. Sent again in a while, not refused for good.)
                        Ok(false) if !view.local.knows_its_own() => {
                            return Ok(Some(refused(
                                id,
                                "This computer is still reading its conversations.",
                                true,
                                None,
                            )));
                        }
                        Ok(false) => {
                            return Ok(Some(refused(
                                id,
                                "That conversation isn't one this computer lists, nor one you started: write to one that list_agents names.",
                                false,
                                None,
                            )));
                        }
                        Err(error) => {
                            return Ok(Some(refused(
                                id,
                                &format!("It didn't reach it: {error}"),
                                true,
                                None,
                            )));
                        }
                    }
                }
            }
        }
        let key_text = encode(&key);
        let counted_as = format!(
            "{}:{key_text}",
            if note.is_some() { "note" } else { "peer" }
        );
        if !count(&self.reader.run, &counted_as, now, true)? {
            return Ok(Some(refused(
                id,
                "It's sent a lot of messages in the last few minutes.",
                true,
                None,
            )));
        }
        // (Whole: one mail, or parts that together are at most `parts::MOST_PEER_MAIL`.)
        let text = letter.text.clone();
        let mut sender = None;
        let (immediate, when_queued, from, words, steer) = if let Some(ref note) = note {
            let from = cut(&note.from, 200).to_owned();
            let mut metadata = note
                .line
                .as_ref()
                .map(|line| json!({"kuvo":{"note":{"from":from,"line":line}}}));
            if note.from == kuvo_engine::SESSION_NEWS_FROM && let Some(metadata) = &mut metadata {
                self.engine.read_session_news(&letter.to, &text, &mut metadata["kuvo"]).await;
            }
            if let Some(result) = &note.send_result {
                let fields = metadata.get_or_insert_with(|| json!({"kuvo":{}}));
                fields["kuvo"]["sendResult"] = json!(result);
            }
            (
                LetterText { text, metadata },
                None,
                from,
                note.words.clone(),
                note.delivery == NoteDelivery::Steer,
            )
        } else {
            sender = self.sender(view, key, letter.from.as_deref());
            let name = sender
                .as_ref()
                .map(|(_, name)| name.to_string())
                .unwrap_or_else(|| unknown_sender(view, &key));
            let address = sender.as_ref().map_or("unknown", |(from, _)| *from);
            // Marked as one written here is: its starter, from the recipient's own marks, or Chief,
            // as the writer's computer announces its bots.
            let setup = self.ownership.setup_id();
            let chief = sender.is_some()
                && view.announced.get(&encode(&key)).is_some_and(|said| {
                    said.list.iter().any(|agent| agent.session == address && agent.is_chief_of(setup.as_deref()))
                });
            let is_bot = match self.reader.run.parent() {
                Some(home) => kuvo_engine::bots_own(&home.join("bots"), &letter.to).await,
                None => false,
            };
            let compose = |waiting| {
                LetterText::from_agent(&name, address, &text, &session, chief, is_bot, waiting)
            };
            let waiting = sender.is_some() && letter.wait;
            (
                compose(waiting),
                waiting.then(|| compose(false)),
                name,
                text,
                true,
            )
        };
        let Delivery::Submit { prompt: prompt_id } = self
            .receipts()?
            .begin(&id, note.is_some(), now)
            .map_err(io::Error::other)?
        else {
            return Ok(Some(delivered(id)));
        };
        match self
            .engine
            .deliver_letter(
                &letter.to,
                LetterPrompt {
                    id: prompt_id.clone(),
                    immediate,
                    when_queued,
                    from,
                    words,
                    timing: if note.is_none() {
                        LetterTiming::parse(letter.other.get("delivery").and_then(Value::as_str))
                            // COMPAT(2027-03-11): Read mail written before typed letter timing. Goes when no supported peer, client or rollback release uses the earlier protocol.
                            .unwrap_or(LetterTiming::Legacy { steer })
                    } else {
                        LetterTiming::Legacy { steer }
                    },
                },
            )
            .await
        {
            Ok(delivered_letter) => {
                let mut receipt = delivered(id.clone());
                if let Some(session) = note.as_ref()
                    .filter(|note| note.from == kuvo_engine::SESSION_NEWS_FROM)
                    .and_then(|note| note.ask_turn.as_ref())
                    .filter(|id| crate::ownership::session_id(id))
                {
                    self.engine.ask_turn(encode(&key), id.as_str().to_owned(), kuvo_engine::AskTurn::Delivered {
                        session: session.clone(), starter: letter.to.clone(), message: prompt_id.clone(),
                    }).await?;
                }
                if note.is_none() && letter.wait {
                    if let (
                        Some((from, _)),
                        LetterDelivery::Accepted | LetterDelivery::Started | LetterDelivery::Steered,
                    ) = (&sender, &delivered_letter) {
                        let duty = answers::Duty::new(&id, &letter.to, prompt_id, from, key, now);
                        answers::owe(&self.reader.run, &duty)?;
                    } else {
                        let why = match (&sender, &delivered_letter) {
                            (Some(_), LetterDelivery::Queued(reason)) => reason.clone(),
                            _ => "Its answer can't come back to you: it doesn't know who you are.".into(),
                        };
                        answers::settled(&self.reader.run, &id, &encode(&key), now, Some(why.clone()))?;
                        receipt.answer = Some(false);
                        receipt.why = Some(why);
                    }
                }
                self.receipts()?
                    .accepted(&id, note.is_some(), now)
                    .map_err(io::Error::other)?;
                self.resume_answers()?;
                // A letter cut by an older sender (or a rollback) still tells its sender it went
                // only in part: this computer sees the cut in the text it received.
                if note.is_none()
                    && view.roster.here != Some(key)
                    && crate::outbox::cut_short(&letter.text)
                    && let Some(sender) = letter
                        .from
                        .as_deref()
                        .filter(|sender| !sender.trim().is_empty())
                {
                    let name = session["title"]
                        .as_str()
                        .filter(|title| !title.trim().is_empty())
                        .map(plain_name)
                        .filter(|title| !title.is_empty())
                        .unwrap_or_else(|| "that chat".into());
                    let computer = plain_name(&view.roster.name);
                    let line = format!("Your message to {name} on {computer} was sent only in part");
                    let text = format!(
                        "[Sent in part] {line}: {computer} can’t take a message this long. Its reader sees where it was cut and can ask you for the rest."
                    );
                    let fields = json!({
                        "from": "Your other computers",
                        "words": text,
                        "line": line,
                        "delivery": "queue",
                    });
                    let notice_id = crate::outbox::sent_in_part_id(&id);
                    if let Err(error) = self.leave_answer(
                        &notice_id,
                        Letter {
                            to: sender.to_owned(),
                            text,
                            from: None,
                            at: Some(now),
                            peer: Some(encode(&key)),
                            sent_to: None,
                            wait: false,
                            answers: None,
                            read: None,
                            note: fields.as_object().cloned(),
                            refused: false,
                            other: Default::default(),
                        },
                    ) {
                        eprintln!("Could not tell the sender its message was sent only in part: {error}");
                    }
                }
                if view.roster.here != Some(key)
                    && let Some(about) = note
                        .as_ref()
                        .and_then(|note| note.about.as_ref())
                        .and_then(Value::as_array)
                {
                    let sessions = about
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|session| crate::ownership::session_id(session))
                        .take(100);
                    let made = letter
                        .other
                        .get("made")
                        .and_then(Value::as_u64)
                        .unwrap_or(now);
                    self.homes.remember(&self.reader.run, sessions, &key, made.min(now));
                }
                Ok(Some(receipt))
            }
            Err(error) => {
                count(&self.reader.run, &counted_as, now, false)?;
                let message = if error.reply().status.as_u16() == 409 {
                    MOVED
                } else {
                    "It couldn't be given to that conversation yet."
                };
                Ok(Some(refused(id, message, true, None)))
            }
        }
    }

    async fn read_transcript(
        &mut self,
        key: ComputerKey,
        id: Id,
        request: Letter,
        now: u64,
    ) -> io::Result<Delivered> {
        const MOVING_READ: &str = "It's moving to another computer: it's read once it's there.";
        let Some(from) = request.from.filter(|from| {
            from.strip_prefix("ses_").is_some_and(|suffix| {
                (1..=60).contains(&suffix.len())
                    && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        }) else {
            return Ok(refused(id, "Its answer has nowhere to go.", false, None));
        };
        let moving = |to: &str| {
            self.ownership
                .scope(to, None)
                .map(|scope| {
                    scope.held
                        || scope.owner.is_some_and(|owner| !owner.local)
                        || scope
                            .letter_home
                            .is_some_and(|(home, _)| Some(home) != scope.here)
                })
                .map_err(io::Error::other)
        };
        if moving(&request.to)? {
            return Ok(refused(id, MOVING_READ, true, None));
        }
        let result = self
            .transcript(
                &request.to,
                &from,
                request.read.as_ref().is_some_and(|read| read.get("stopped") == Some(&Value::Bool(true))),
                request
                    .read
                    .as_ref()
                    .and_then(|read| read.get("query"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            )
            .await;
        let words = match result {
            Ok(words) => words,
            Err(error) => return Ok(refused(id, &error.message, error.retry, None)),
        };
        if moving(&request.to)? {
            return Ok(refused(id, MOVING_READ, true, None));
        }
        let hash = Sha256::digest(format!("{} read by {}", id.as_str(), encode(&key)));
        let answer =
            Id::try_from(format!("ltr_{}", &encode(&hash)[..22])).map_err(io::Error::other)?;
        self.leave_answer(
            &answer,
            Letter {
                to: from,
                from: Some(request.to),
                text: words,
                at: None,
                peer: Some(encode(&key)),
                sent_to: None,
                wait: false,
                answers: Some(id.clone()),
                read: Some(Default::default()),
                note: None,
                refused: false,
                other: Default::default(),
            },
        )?;
        self.receipts()?
            .accepted(&id, false, now)
            .map_err(io::Error::other)?;
        Ok(delivered(id))
    }

    async fn transcript(
        &self,
        session: &str,
        from: &str,
        stopped: bool,
        query: Option<&str>,
    ) -> Result<String, ReadFailure> {
        let unavailable = |error: MoveEngineError| ReadFailure {
            message: format!("It couldn't be read: {error}"),
            retry: true,
        };
        let info = self
            .engine
            .letter_lookup(session)
            .await
            .map_err(unavailable)?
            .ok_or_else(|| ReadFailure {
                message: "Its coding agents aren't running here now: it comes again once they are."
                    .into(),
                retry: true,
            })?;
        let refuse = |message: &str| ReadFailure {
            message: message.into(),
            retry: false,
        };
        if info["parentID"].as_str().is_some_and(|s| !s.is_empty()) {
            return Err(refuse("It's a subagent's conversation."));
        }
        if kuvo_engine::old_seat::is(&info) {
            return Err(refuse("It's a seat in a group chat."));
        }
        if archived(&info)
            && (self.engine.letter_lookup(from).await.map_err(unavailable)?.is_some()
                || !started_under(&self.engine, &info, from)
                    .await
                    .map_err(unavailable)?)
        {
            return Err(refuse(
                "It's archived, and only the conversation that started this work can read it.",
            ));
        }
        let title = info["title"]
            .as_str()
            .filter(|title| !title.is_empty())
            .unwrap_or("New session");
        let read = if stopped {
            self.engine.how_it_ended(session, title, false).await
        } else {
            self.engine
                .transcript(
                    session,
                    title,
                    query,
                    TranscriptScope::Peer,
                    &CancellationToken::new(),
                )
                .await
        };
        read.map_err(|error| ReadFailure {
            message: format!("It couldn't be read: {error}"),
            retry: !matches!(error, TranscriptError::Refused(_)),
        })
    }

    fn sender<'a>(
        &self,
        view: &'a View,
        key: ComputerKey,
        from: Option<&'a str>,
    ) -> Option<(&'a str, Cow<'a, str>)> {
        let from = from?;
        let scope = self.ownership.scope(from, None).ok()?;
        if scope.owner?.key != Some(key) {
            return None;
        }
        let name = if view.roster.here == Some(key) {
            Cow::Borrowed(
                view.local
                    .list
                    .as_ref()?
                    .sessions
                    .get(from)?
                    .facts
                    .title
                    .as_deref()?,
            )
        } else if let Some(agent) = view
            .announced
            .get(&encode(&key))
            .and_then(|said| said.list.iter().find(|agent| agent.session == from))
        {
            Cow::Borrowed(agent.name.as_str())
        } else {
            Cow::Owned(crate::moves::switched_sender(&self.reader.run, from, &key)?)
        };
        Some((from, name))
    }

    async fn accept_answer(
        &mut self,
        view: &View,
        key: ComputerKey,
        letter: &Letter,
        answered: &Id,
        incoming: &Id,
        now: u64,
    ) -> io::Result<bool> {
        let run = self.reader.run.clone();
        let sender = self.sender(view, key, letter.from.as_deref());
        // The engine can already answer for a moved-in conversation while
        // the last full session list still omits it.
        let local_name = if sender.is_none()
            && view.roster.here == Some(key)
            && letter.read.is_none()
            && let Some(from) = letter.from.as_deref()
            && let Ok(Some(info)) = self.engine.letter_lookup(from).await
        {
            Some((
                from,
                info["title"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("New session")
                    .to_owned(),
            ))
        } else {
            None
        };
        let sender = sender.or_else(|| local_name.map(|(from, name)| (from, Cow::Owned(name))));
        // The awaited letter may be the only record left after a restart.
        self.outbox()?
            .answer(&key, answered, incoming, now, |sent| {
                if sent.read.is_some() {
                    if !tool_alive(&run, answered, now) {
                        return None;
                    }
                    let words = letter
                        .note
                        .as_ref()
                        .and_then(|note| note.get("words"))
                        .and_then(Value::as_str)
                        .unwrap_or(&letter.text);
                    let mut reply = json!({"text":cut(words, READ_BY_MAIL), "read":true});
                    if letter.refused {
                        reply["isError"] = true.into();
                    }
                    return Some(reply);
                }
                let fallback = unknown_sender(view, &key);
                let (from, name) = sender
                    .as_ref()
                    .map_or(("unknown", fallback.as_str()), |(from, name)| {
                        (*from, name.as_ref())
                    });
                Some(
                    json!({"text":cut(&letter.text, ANSWER_TEXT), "to":sent.from,
                "from":from, "name":name}),
                )
            })
            .map_err(io::Error::other)
    }
}

fn archived(info: &Value) -> bool {
    info.pointer("/metadata/kuvo.archived") == Some(&Value::Bool(true))
        || info.pointer("/metadata/kuvo/archived") == Some(&Value::Bool(true))
        || info
            .pointer("/time/archived")
            .and_then(Value::as_u64)
            .is_some_and(|at| at != 0)
}

async fn started_under(
    engine: &Engine,
    info: &Value,
    lead: &str,
) -> Result<bool, kuvo_engine::MoveEngineError> {
    let mut above = info.clone();
    for _ in 0..20 {
        let metadata = &above["metadata"]["kuvo"];
        let Some(parent) = metadata["startedBy"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        let contains_lead = metadata["line"].as_array().map_or(parent == lead, |line| {
            line.iter()
                .rev()
                .filter_map(Value::as_str)
                .take(20)
                .any(|id| id == lead)
        });
        if contains_lead {
            return Ok(true);
        }
        let Some(parent) = engine.letter_lookup(parent).await? else {
            return Ok(false);
        };
        if parent["parentID"].as_str().is_some_and(|id| !id.is_empty()) {
            return Ok(false);
        }
        above = parent;
    }
    Ok(false)
}

fn letter_prompt(name: &str, address: &str, text: &str, waiting: bool) -> String {
    let hint = kuvo_engine::letter_hint(address, &Value::Null, false, waiting);
    format!("[Message from {name} · {address}] ({hint})\n\n{text}")
}

enum AnswerProgress {
    Pending,
    Finished(Option<String>),
}

async fn wait_for_answer(
    engine: AgentMove,
    session: String,
    prompt: String,
) -> io::Result<AnswerProgress> {
    // Each worker takes a bounded turn; the obligation itself never expires
    // just because the box was offline. Retry the exact transcript anchor.
    let answer = time::timeout(Duration::from_millis(LIMIT), async {
        // (Followed from the start: a turn that ends, or words saved, before the first read are
        // still heard of.)
        let (mut turns, mut saved) = (engine.running_changes(), engine.message_changes());
        // A moment for the letter to reach the conversation and its turn to begin.
        time::sleep(FIRST_READ).await;
        loop {
            // Read once its turn is over: as the agents' turns change, and, out of a turn, as
            // words are saved (its last ones can be saved a moment after its turn ends).
            let resting = !engine.running(&session);
            if resting {
                match answer_after(&engine, &session, &prompt).await? {
                    AnswerProgress::Pending => {}
                    finished => return Ok(finished),
                }
            }
            match (&mut turns, &mut saved) {
                (Some(turns), Some(saved)) => tokio::select! {
                    changed = turns.changed() => if changed.is_err() { std::future::pending::<()>().await },
                    changed = saved.changed(), if resting => if changed.is_err() { std::future::pending::<()>().await },
                },
                // (Agents that don't tell of their turns or words: looked at every two seconds.)
                _ => time::sleep(Duration::from_secs(2)).await,
            }
        }
    }).await;
    match answer {
        Ok(result) => result,
        Err(_) => Ok(AnswerProgress::Pending),
    }
}

async fn answer_after(engine: &AgentMove, session: &str, prompt: &str) -> io::Result<AnswerProgress> {
    const PAGE: u32 = 32;
    let mut after = prompt.to_owned();
    let mut text = String::new();
    let mut remaining = ANSWER_TEXT;
    let mut ended = false;
    // Agent and composer IDs do not share an ordering. Start at the exact
    // stored prompt, and follow transcript positions through as many pages as
    // this answer needs, not through the previous or following user's turns.
    'pages: loop {
        let messages = engine.messages_after(session, &after, PAGE).await.map_err(io::Error::other)?;
        for message in &messages {
            match message["type"].as_str() {
                Some("user" | "idle") => { ended = true; break 'pages; }
                Some("assistant") => {
                    let parts = message["content"].as_array().map(Vec::as_slice).unwrap_or_default();
                    let words = parts
                        .iter()
                        .filter(|part| part["type"] == "text")
                        .filter_map(|part| part["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !words.is_empty() {
                        let words = if text.is_empty() { words } else { format!("\n\n{words}") };
                        let kept = cut(&words, remaining);
                        text.push_str(kept);
                        remaining -= kept.encode_utf16().count();
                        if kept.len() != words.len() || remaining == 0 {
                            remaining = 0;
                            break 'pages;
                        }
                    }
                }
                _ => {}
            }
        }
        if messages.len() < PAGE as usize {
            break;
        }
        let next = messages.last().and_then(|row| row.get("id")).and_then(Value::as_str).ok_or(io::ErrorKind::InvalidData)?;
        if after == next {
            break;
        }
        after = next.to_owned();
    }
    Ok(if !text.is_empty() && (ended || remaining == 0) {
        AnswerProgress::Finished(Some(text))
    } else if ended {
        AnswerProgress::Finished(None)
    } else {
        AnswerProgress::Pending
    })
}

fn unknown_sender(view: &View, key: &ComputerKey) -> String {
    let name = view
        .roster
        .member(key)
        .map(|peer| plain_name(&peer.name))
        .unwrap_or_default();
    let place = if name.is_empty() {
        "another computer"
    } else {
        &name
    };
    format!("an agent on {place}")
}

fn tool_alive(run: &Path, id: &Id, now: u64) -> bool {
    let replies = run.join("replies");
    if replies.join(format!("{}.gaveup", id.as_str())).exists() {
        return false;
    }
    std::fs::metadata(replies.join(format!("{}.alive", id.as_str())))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .is_some_and(|updated| u128::from(now).saturating_sub(updated.as_millis()) <= 10_000)
}

fn tell_sender_sent_in_part(
    outbox: &mut Outbox,
    view: &View,
    run: &Path,
    here: ComputerKey,
    id: &Id,
    letter: &Letter,
    peer: Option<&ComputerKey>,
    now: u64,
) -> io::Result<()> {
    if letter.note.is_some()
        || letter.answers.is_some()
        || letter.read.is_some()
        || letter.other.contains_key("call")
    {
        return Ok(());
    }
    let Some(sender) = letter.from.as_deref().filter(|sender| !sender.trim().is_empty()) else {
        return Ok(());
    };
    let mut addressed = letter.clone();
    if let Some(peer) = peer {
        addressed.sent_to = Some(encode(peer));
    }
    let context = failure_context(view, run, here, id, &addressed, now);
    let computer = if context.computer.is_empty() {
        peer.map(|peer| {
            view.roster
                .member(peer)
                .map(|member| plain_name(&member.name))
                .unwrap_or_else(|| "another computer".into())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "another computer".into())
    } else {
        context.computer
    };
    let name = if context.conversation.is_empty() {
        "that chat".to_owned()
    } else {
        context.conversation
    };
    let line = format!("Your message to {name} on {computer} was sent only in part");
    let text = format!(
        "[Sent in part] {line}: {computer} can’t take a message this long. Its reader sees where it was cut and can ask you for the rest."
    );
    let note = json!({
        "from": "Your other computers",
        "words": text,
        "line": line,
        "delivery": "queue",
    });
    let notice_id = crate::outbox::sent_in_part_id(id);
    outbox
        .enqueue(
            &notice_id,
            &Letter {
                to: sender.to_owned(),
                text,
                from: None,
                at: Some(now),
                peer: Some(encode(&here)),
                sent_to: None,
                wait: false,
                answers: None,
                read: None,
                note: note.as_object().cloned(),
                refused: false,
                other: Default::default(),
            },
        )
        .map_err(io::Error::other)?;
    Ok(())
}

fn failure_context(
    view: &View,
    run: &Path,
    here: ComputerKey,
    id: &Id,
    letter: &Letter,
    now: u64,
) -> FailureContext {
    let peer = letter.sent_to.as_deref();
    let title = peer
        .and_then(|peer| view.announced.get(peer))
        .into_iter()
        .chain(view.announced.values())
        .flat_map(|copy| &copy.list)
        .find(|agent| agent.session == letter.to)
        .map(|agent| agent.name.as_str())
        .or_else(|| {
            view.local
                .list
                .as_ref()?
                .sessions
                .get(&letter.to)?
                .facts
                .title
                .as_deref()
        })
        .unwrap_or_default();
    let mac = is_mac(run);
    let computer = peer
        .and_then(decode_exact)
        .and_then(|peer| {
            if peer == here {
                Some(if mac { "this Mac" } else { "this machine" })
            } else {
                view.roster.member(&peer).map(|peer| peer.name.as_str())
            }
        })
        .unwrap_or_default();
    let tool_waiting = !mac && letter.wait && tool_alive(run, id, now);
    FailureContext {
        conversation: plain_name(title),
        computer: plain_name(computer),
        tool_waiting,
    }
}

fn prior_or_refused(receipts: &Receipts, letter: &IncomingLetter, now: u64) -> io::Result<Option<Delivered>> {
    if receipts.seen(&letter.id, now).map_err(io::Error::other)? {
        return Ok(Some(delivered(letter.id.clone())));
    }
    Ok(letter.refusal(now))
}

fn receipt_question(id: &Id, now: u64) -> Envelope {
    Envelope(serde_json::Map::from_iter([
        ("at".into(), json!(now)), ("letterReceipt".into(), json!(id)),
    ]))
}

fn delivered(id: Id) -> Delivered {
    Delivered {
        id,
        ok: true,
        why: None,
        retry: None,
        answer: None,
        lives: None,
    }
}

fn refused(id: Id, why: &str, retry: bool, lives: Option<String>) -> Delivered {
    Delivered {
        id,
        ok: false,
        why: Some(why.into()),
        retry: retry.then_some(true),
        answer: None,
        lives,
    }
}

fn envelope_field<T: serde::de::DeserializeOwned>(mail: &Envelope, field: &str) -> Option<T> {
    serde_json::from_value(mail.0.get(field)?.clone()).ok()
}

fn cut(text: &str, most: usize) -> &str {
    let mut used = 0;
    for (start, ch) in text.char_indices() {
        used += ch.len_utf16();
        if used > most {
            return &text[..start];
        }
    }
    text
}

fn count(run: &Path, key: &str, at: u64, add: bool) -> io::Result<bool> {
    let _turn = tool_limits(run)?;
    let file = run.join("tool-limits.json");
    let mut saved = files::read(&file)?
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut messages = saved["messages"].as_object().cloned().unwrap_or_default();
    messages.retain(|_, events| {
        if let Some(events) = events.as_array_mut() {
            events.retain(|value| {
                value
                    .as_u64()
                    .is_some_and(|when| at.saturating_sub(when) < LIMIT)
            });
            return !events.is_empty();
        }
        false
    });
    let events = messages
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .expect("kept counts are arrays");
    if add && events.len() >= 20 {
        return Ok(false);
    }
    if add {
        events.push(at.into());
    } else if let Some(index) = events.iter().position(|when| when.as_u64() == Some(at)) {
        events.remove(index);
    }
    if events.is_empty() {
        messages.remove(key);
    }
    saved["messages"] = messages.into();
    files::write_atomic(&file, &serde_json::to_vec(&saved)?)?;
    Ok(true)
}

#[cfg(test)]
mod answer_wait_tests {
    //! Waiting on the answer to a letter this computer's conversation was asked, through a
    //! stand-in coding agent whose turn and transcript the test moves; the engine is real and the
    //! clock waits.

    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use kuvo_engine::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};
    use serde_json::{Value, json};
    use tokio::{sync::watch, time::Instant};

    use super::{AnswerProgress, wait_for_answer};

    const SESSION: &str = "ses_asked";
    const PROMPT: &str = "msg_letter";

    struct Agent {
        running: watch::Sender<Arc<BTreeSet<String>>>,
        rows: Mutex<Vec<Value>>,
        saved: watch::Sender<u64>,
    }

    impl Agent {
        fn new(turn: bool, rows: Vec<Value>) -> Arc<Self> {
            let running = if turn { BTreeSet::from([SESSION.to_owned()]) } else { BTreeSet::new() };
            Arc::new(Self { running: watch::channel(Arc::new(running)).0, rows: Mutex::new(rows), saved: watch::channel(0).0 })
        }
        fn save(&self, row: Value) {
            self.rows.lock().unwrap().push(row);
            self.saved.send_modify(|count| *count += 1);
        }
    }

    impl AgentSessionSource for Agent {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
            Some(self.running.subscribe())
        }
        fn message_changes(&self) -> Option<watch::Receiver<u64>> {
            Some(self.saved.subscribe())
        }
        fn after<'a>(&'a self, _: &'a str, message: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
            let rows = self.rows.lock().unwrap().clone();
            Box::pin(async move {
                assert_eq!(message, PROMPT);
                Ok(rows)
            })
        }
    }

    /// Its answer is read as its turn ends, not on the next of fixed looks; and its last words,
    /// saved well after the agents said the turn ended, are read as they're saved.
    #[tokio::test(start_paused = true)]
    async fn an_answer_is_read_as_its_turn_ends_and_its_last_words_as_theyre_saved() {
        let home = tempfile::tempdir().unwrap();
        let agent = Agent::new(true, Vec::new());
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(agent.clone());
        let began = Instant::now();
        let waiting = tokio::spawn(wait_for_answer(
            engine.agent_move().unwrap(),
            SESSION.to_owned(),
            PROMPT.to_owned(),
        ));
        tokio::time::sleep(Duration::from_secs(20)).await;
        agent.save(json!({"id": "msg_1", "type": "assistant", "content": [{"type": "text", "text": "Three files changed."}]}));
        agent.running.send_replace(Arc::new(BTreeSet::new()));
        tokio::time::sleep(Duration::from_millis(10_300)).await;
        assert!(!waiting.is_finished(), "its answer was taken before it ended");
        agent.save(json!({"id": "msg_2", "type": "idle"}));
        let answer = waiting.await.unwrap().unwrap();
        assert!(matches!(answer, AnswerProgress::Finished(Some(ref text)) if text == "Three files changed."));
        assert_eq!(began.elapsed(), Duration::from_millis(30_300));
    }

    /// A conversation that ended its turn with nothing to say, before the first read: no answer.
    #[tokio::test(start_paused = true)]
    async fn a_turn_ended_with_no_words_before_the_first_read_answers_nothing() {
        let home = tempfile::tempdir().unwrap();
        let agent = Agent::new(false, vec![json!({"id": "msg_1", "type": "idle"})]);
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(agent.clone());
        let began = Instant::now();
        let answer = wait_for_answer(engine.agent_move().unwrap(), SESSION.to_owned(), PROMPT.to_owned())
            .await
            .unwrap();
        assert!(matches!(answer, AnswerProgress::Finished(None)));
        assert_eq!(began.elapsed(), super::FIRST_READ);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{directory::{Member, PreparedRelease, Roster}, session::ComputerKind, setup_lists::{BridgeAdmission, controlled_reader}};

    #[test]
    fn one_late_receipt_asks_only_for_its_id() {
        let run = tempfile::tempdir().unwrap();
        let now = 1_800_000_000_000;
        let id: Id = format!("ltr_{}", "z".repeat(22)).try_into().unwrap();
        let mut seen = std::collections::BTreeMap::new();
        for n in 0..12000 { seen.insert(format!("ltr_{n:022}"), now); }
        seen.insert(id.as_str().to_owned(), now);
        std::fs::write(run.path().join("letters-seen.json"), serde_json::to_vec(&seen).unwrap()).unwrap();
        let receipts = Receipts::open(run.path()).unwrap();
        assert!(receipts.seen(&id, now).unwrap());
        let peer = kuvo_wire::keys::Identity::new().public();
        let bytes = |mail: Envelope| mail.seal(&[5; 32], &peer).unwrap().len();
        assert_eq!(bytes(receipt_question(&id, now)), 136);
        assert_eq!(bytes(delivered(id).envelope(now)), 149);
    }

    #[test]
    fn a_delayed_replay_returns_the_first_receipt_even_after_expiry() {
        let run = tempfile::tempdir().unwrap();
        let at = 1_800_000_000_000_u64;
        let now = at + 86_400_001;
        let letter: IncomingLetter = serde_json::from_value(json!({
            "id":"ltr_replayed", "to":"ses_ada", "at":at, "text":"News"
        })).unwrap();
        let mut receipts = Receipts::open(run.path()).unwrap();
        assert!(!prior_or_refused(&receipts, &letter, now).unwrap().unwrap().ok);
        receipts.accepted(&letter.id, false, at).unwrap();
        drop(receipts);
        let receipts = Receipts::open(run.path()).unwrap();
        assert_eq!(prior_or_refused(&receipts, &letter, now).unwrap(), Some(delivered(letter.id)));
    }

    /// A letter behind an announcement waits for that one, also when only what changed in it came.
    #[tokio::test]
    async fn a_letter_waits_for_the_announcement_before_it() {
        let run = tempfile::tempdir().unwrap();
        let (key, now) = ([2; 32], 1_800_000_000_000);
        let member = Member { id: None, key, address: None, name: "Lab".into(), kind: ComputerKind::Machine };
        let (reader, _) = controlled_reader(run.path().to_owned(), Roster {
            here: Some([1; 32]), main: Some([1; 32]), name: "Studio".into(), members: vec![member.clone()],
        }, BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "same".into() }, local_trial: false }, now);
        let mut view = (*reader.view()).clone();
        let mail = |fields: Value| Envelope(fields.as_object().unwrap().clone());
        let named = |at: i64, session: &str| json!({"at":at,"list":[{"session":session,"name":"Fresh","kind":"session"}]});
        let publish = |view: &mut View, agents: Value| {
            let announcement = view.incoming_announcement(&member, agents, now).unwrap();
            Arc::make_mut(&mut view.announced).insert(encode(&key), announcement);
        };
        publish(&mut view, named(now - 20, "ses_old"));
        let mut incoming = Incoming::default();

        // A whole one says whom it names.
        incoming.note(&view, key, &mail(json!({"agents":named(now - 10, "ses_fresh")})), now);
        assert_eq!(incoming.before(&view, &key, Some("ses_fresh")), Some(now - 10));
        assert_eq!(incoming.before(&view, &key, Some("ses_old")), None);
        // A change doesn't: whoever writes may be new in it.
        incoming.note(&view, key, &mail(json!({"agentsDelta":{"base":now - 10,"at":now,"delta":{}}})), now);
        assert_eq!(incoming.before(&view, &key, Some("ses_fresh")), Some(now));
        assert_eq!(incoming.before(&view, &key, None), None);
        // One from before is nothing to wait for, and nor is this one once it's published.
        incoming.note(&view, key, &mail(json!({"agentsDelta":{"base":now - 20,"at":now - 5,"delta":{}}})), now);
        assert_eq!(incoming.before(&view, &key, Some("ses_fresh")), Some(now));
        publish(&mut view, named(now, "ses_fresh"));
        incoming.note(&view, key, &mail(json!({})), now);
        assert_eq!(incoming.before(&view, &key, Some("ses_fresh")), None);
    }
}
