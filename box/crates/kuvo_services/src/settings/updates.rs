//! Updates across all of a person's computers: how each one's Kuvo stands, as its updater told the
//! others (`kuvo_peers`), the coding agents each tells of, and the choices of how new versions are
//! installed, kept for every computer (`setup_choices`).
use std::path::Path;

use kuvo_agents::program_updates::notices;
use kuvo_peers::{directory::{UpdateFacts, UpdaterFacts}, lists::accounts::Told};
use kuvo_protocol::settings_pages::{every_account::Standing, updates::{self as page, AgentUpdates, Chosen, Computer, Doing, Kuvo, Trouble}};
use kuvo_setup::choices;
use kuvo_store::kuvo_updates;

use super::every_account::{self as accounts, Change, standing};
use super::pages::{computer_title, in_words, said};
use super::*;
use crate::setup_choices;

/// What the page is made of, changed by the updater or another computer's choice.
pub(super) const FILES: [&str; 9] = [
    "run/update.json", "run/keeper-checking", "run/keeper-check-now", "run/keeper-update-step", "run/fleet-cannot.json",
    "run/keeper-feed-failure.json", kuvo_updates::FILE, notices::THEMSELVES, kuvo_agents::removed::EARLY,
];

/// How a computer's Kuvo stands, from what its updater said.
fn kuvo(facts: &UpdateFacts) -> Kuvo<'_> {
    let updater = facts.updater.as_ref();
    let check = updater.and_then(|updater| updater.check.as_deref());
    let doing = match updater.and_then(|updater| updater.doing.as_deref()) {
        _ if facts.switching.is_some() => Some(Doing::Installing),
        Some(UpdaterFacts::INSTALLING) => Some(Doing::Installing),
        Some(UpdaterFacts::PREPARING) => Some(Doing::Preparing),
        _ => None,
    };
    let problem = facts.feed_problem.as_ref();
    let trouble = if let Some(cannot) = &facts.cannot {
        Some(if cannot.refused { Trouble::WentBack(&cannot.reason) } else { Trouble::Failed(&cannot.reason) })
    } else if check == Some("blocked") {
        updater.and_then(|updater| updater.problem.as_deref()).map(Trouble::Blocked)
    } else if facts.feed_unreachable || check == Some("failed") {
        Some(Trouble::Look {
            cause: problem.map_or("unknown", |problem| &problem.cause),
            host: problem.and_then(|problem| problem.host.as_deref()),
            status: problem.and_then(|problem| problem.status),
        })
    } else {
        None
    };
    let runs = facts.kuvo.as_deref();
    let next = facts.switching.as_ref().or(facts.staged.as_ref()).map(|release| release.version.as_str())
        .or_else(|| updater.and_then(|updater| updater.release.as_deref()))
        .or_else(|| facts.cannot.as_ref().map(|cannot| cannot.release.version.as_str()));
    Kuvo {
        runs,
        betas: facts.betas.unwrap_or_else(|| runs.is_some_and(|runs| kuvo_updates::gets_betas(None, runs))),
        next: next.filter(|next| Some(*next) != runs),
        doing,
        trouble,
        never_looked: check == Some("never"),
    }
}

/// This computer's, as it is at this moment: what it's told the others may be a moment older, and
/// that it's looking isn't told at all.
fn here<'a>(facts: &'a UpdateFacts, update: Option<&'a Value>, not_set_up: &'a str) -> Kuvo<'a> {
    let mut kuvo = kuvo(facts);
    let Some(update) = update else { return kuvo };
    if let Some(version) = update["version"].as_str() {
        kuvo.runs = Some(version);
        kuvo.next = kuvo.next.filter(|next| *next != version);
    }
    if update["updating"] == "checking" {
        kuvo.doing = Some(Doing::Looking);
    }
    if let Some(why) = update["blocked"].as_str().or_else(|| (update["setUp"] != true).then_some(not_set_up)) {
        kuvo.trouble = Some(Trouble::Blocked(why));
    }
    kuvo
}

fn chosen(home: &Path) -> Chosen {
    let before = setup_choices::said(home, kuvo_store::now_ms()).before;
    Chosen {
        betas: kuvo_updates::betas(home),
        agents: notices::agent_updates(home),
        agents_before: before.iter().any(|key| key == choices::AGENT_UPDATES)
            .then(|| setup_choices::before_of(home, &[choices::AGENT_UPDATES.to_owned()]).get(choices::AGENT_UPDATES)?.as_str().and_then(AgentUpdates::parse))
            .flatten(),
    }
}

pub async fn read(ctx: &Context) -> Value {
    let peers = &ctx.settings.peers;
    let home = ctx.settings.home.clone();
    let (title, catalog, update, chosen) = tokio::join!(
        computer_title(ctx),
        model_settings::catalog(ctx),
        ctx.ask(Method::GET, "kuvo/update", None),
        tokio::task::spawn_blocking(move || chosen(&home)),
    );
    let (mut catalog, update) = (catalog.unwrap_or_default(), update.ok());
    let own_agents = catalog["agents"].take();
    let (view, now) = (peers.view(), peers.now());
    let told = view.accounts(now);
    let facts: Vec<UpdateFacts> = told.iter().map(|each| {
        if each.origin.here {
            return view.local_updates().clone();
        }
        kuvo_wire::keys::decode_exact(&each.origin.computer.id).and_then(|key| view.peer_update(&key, now).1).unwrap_or_default()
    }).collect();
    let not_set_up = format!("Updates aren’t set up for {} yet.", in_words(&title));
    let computers: Vec<Computer> = told.iter().zip(&facts).map(|(told, facts)| {
        let at = if told.origin.here { Standing::Answers } else { standing(told, None) };
        let mut kuvo = if told.origin.here { here(facts, update.as_ref(), &not_set_up) } else { kuvo(facts) };
        if told.origin.standing.updating() == Some(true) {
            kuvo.doing = Some(Doing::Installing);
        }
        Computer {
            id: &told.origin.computer.id,
            name: if told.origin.here { &title } else { &told.origin.computer.name },
            here: told.origin.here,
            // (A Kuvo from before accounts were told can be away too: that's `Older` to them.)
            away: !told.origin.here && told.origin.standing.away() && told.origin.standing.updating() != Some(true),
            can: at == Standing::Answers,
            kuvo,
            agents: if told.origin.here { own_agents.as_array().map(Vec::as_slice) }
                else { told.accounts.as_ref().filter(|_| at == Standing::Answers).map(|accounts| &accounts.rows[..]) },
        }
    }).collect();
    stamped(page::page(&computers, &chosen.unwrap_or_default()))
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let home = ctx.settings.home.clone();
    let given = value.as_str().unwrap_or_default();
    let no = || bad("Pick one of its choices.");
    let saved = match at["id"].as_str() {
        Some(page::KUVO) => {
            let betas = match given { page::BETAS => true, page::RELEASES => false, _ => return Err(no()) };
            tokio::task::spawn_blocking(move || kuvo_updates::choose_betas(&home, Some(betas))).await
        }
        Some(page::AGENTS) => {
            let chosen = AgentUpdates::parse(given).ok_or_else(no)?;
            tokio::task::spawn_blocking(move || notices::choose_agent_updates(&home, Some(chosen))).await
        }
        _ => return Err(bad("That isn't something to change.")),
    };
    saved.map_err(io::Error::other).flatten()
        .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn’t be saved: {error}")))?;
    setup_choices::look();
    Ok(())
}

pub async fn act(ctx: &Context, row: &Value, action: &Value) -> Result<(), Refusal> {
    let told = ctx.settings.peers.view().accounts(ctx.settings.peers.now());
    let answers = |each: &&Told| each.origin.here || standing(each, None) == Standing::Answers;
    let on = row["value"]["on"].as_array().map(Vec::as_slice).unwrap_or_default();
    let one = row["id"].as_str().and_then(|id| id.strip_prefix("computer-"));
    // Each computer it's for, and there, which account's agent is updated (none: it looks for a release).
    let targets: Vec<(&Told, Option<&str>)> = match action["id"].as_str() {
        Some("update") => on.iter().filter_map(|on| Some((told.iter().filter(answers).find(|each| on["computer"] == each.origin.computer.id.as_str())?, Some(on["account"].as_str()?)))).collect(),
        Some(page::AGAIN) => told.iter().filter(answers).filter(|each| Some(each.origin.computer.id.as_str()) == one).map(|each| (each, None)).collect(),
        Some(page::LOOK) => told.iter().filter(answers).map(|each| (each, None)).collect(),
        _ => return Err(no_action()),
    };
    if targets.is_empty() {
        return Err(refused(StatusCode::CONFLICT, "That computer isn’t answering. Try again once it does."));
    }
    let done = futures_util::future::join_all(targets.iter().map(|(at, account)| async move {
        match account {
            Some(account) => accounts::change(ctx, at, Change { does: "update".into(), account: (*account).into(), side: "agents".into(), ..Change::default() }).await.map(drop),
            None if at.origin.here => look(ctx).await,
            None => accounts::ask(ctx, at, "updates", page::LOOK, json!({})).await.map(drop),
        }
    })).await;
    let mut failed = Vec::new();
    for ((at, _), done) in targets.iter().zip(done) {
        let Err(error) = done else { continue };
        if targets.len() == 1 {
            return Err(error);
        }
        let name = if at.origin.here { computer_title(ctx).await } else { at.origin.computer.name.clone() };
        failed.push(format!("{name}: {}", said(error, "it couldn’t be done.").await));
    }
    if failed.is_empty() { Ok(()) } else { Err(refused(StatusCode::BAD_GATEWAY, format!("Not done on {}", failed.join(" ")))) }
}

/// Looks for new versions on this computer now, of Kuvo and of its coding agents, and gets them
/// where that's how they're installed. One that failed is tried again.
async fn look(ctx: &Context) -> Result<(), Refusal> {
    let (kuvo, agents) = tokio::join!(
        ctx.ask(Method::POST, "kuvo/update", Some(json!({ "now": true }))),
        ctx.ask(Method::POST, "kuvo/agents/check-updates", Some(json!({}))),
    );
    kuvo.and(agents).map(drop)
}

impl ArchiveHandle {
    /// What another of the person's computers asks of this one's updates. Called only by the peer
    /// lane, which has verified its sender.
    pub async fn update_change(&self, dispatcher: Dispatcher, item: &str) -> (u16, Value) {
        let ctx = self.local_context(dispatcher);
        let done = if item == page::LOOK { look(&ctx).await } else { Err(no_action()) };
        match done {
            Ok(()) => (200, json!({})),
            Err(error) => (error.status().as_u16(), json!({ "message": said(error, "It couldn’t be done.").await })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(value: Value) -> UpdateFacts {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn what_a_computers_updater_said_is_told_apart() {
        let release = json!({ "version": "0.8.0-beta.2", "sha256": "a" });
        let failed = |more: Value| {
            let mut cannot = json!({ "version": "0.8.0-beta.2", "sha256": "a", "reason": "The disk is full", "fixable": true });
            cannot.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            facts(json!({ "kuvo": "0.8.0-beta.1", "cannot": cannot }))
        };
        let (again, never) = (failed(json!({})), failed(json!({ "refused": true })));
        assert_eq!((kuvo(&again).trouble, kuvo(&again).next), (Some(Trouble::Failed("The disk is full")), Some("0.8.0-beta.2")));
        assert_eq!(kuvo(&never).trouble, Some(Trouble::WentBack("The disk is full")));
        let switching = facts(json!({ "kuvo": "0.8.0-beta.1", "switching": release }));
        assert_eq!((kuvo(&switching).doing, kuvo(&switching).next), (Some(Doing::Installing), Some("0.8.0-beta.2")));
        let preparing = facts(json!({ "kuvo": "0.8.0", "updater": { "doing": "preparing", "release": "0.8.1" } }));
        assert_eq!((kuvo(&preparing).doing, kuvo(&preparing).next, kuvo(&preparing).betas), (Some(Doing::Preparing), Some("0.8.1"), false));
        let unreachable = facts(json!({ "kuvo": "0.8.0", "feedUnreachable": true, "feedProblem": { "cause": "lookup", "host": "github.com" } }));
        assert_eq!(kuvo(&unreachable).trouble, Some(Trouble::Look { cause: "lookup", host: Some("github.com"), status: None }));
        // A Kuvo from before betas were a choice gets the kind it runs; one that says it, that.
        assert!(kuvo(&facts(json!({ "kuvo": "0.8.0-beta.1" }))).betas);
        assert!(!kuvo(&facts(json!({ "kuvo": "0.8.0-beta.1", "betas": false }))).betas);
    }

    #[test]
    fn this_computers_is_as_it_is_now() {
        let told = facts(json!({ "kuvo": "0.8.0", "staged": { "version": "0.8.1", "sha256": "a" } }));
        let (looking, not_yet) = (json!({ "version": "0.8.1", "setUp": true, "updating": "checking" }), json!({ "version": "0.8.0", "setUp": false }));
        let now = here(&told, Some(&looking), "no");
        assert_eq!((now.runs, now.next, now.doing, now.trouble), (Some("0.8.1"), None, Some(Doing::Looking), None));
        assert_eq!(here(&told, Some(&not_yet), "Not set up.").trouble, Some(Trouble::Blocked("Not set up.")));
        assert_eq!(here(&told, None, "no").runs, Some("0.8.0"), "what it told, where it can't be asked");
    }
}
