//! What a person asked for in the first setup: given up while it still starts, and asked again.

use futures_util::future::BoxFuture;
use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{AgentKind, Provider},
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
    sign_in::{Attempt, Mode, Page, Request, Status},
};
use kuvo_store::home::Home;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::PathBuf,
    sync::{Arc, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};

/// An agent whose sign-in first gets its program, which never ends the first time.
#[derive(Clone, Default)]
struct Slow(Arc<AtomicUsize>);

struct Login;

impl Attempt for Login {
    fn status(&self) -> Status {
        Status::Pending { page: Page {
            url: "https://example.invalid/sign-in".into(), instructions: "Fixture".into(),
            mode: Mode::Auto, accepts_code: false, user_code: None, message: None,
        }}
    }
    fn submit_code(&self, _: String) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
    fn cancel(&self) {}
}

impl Factory for Slow {
    fn create(&self, _: &kuvo_agents::accounts::Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}

impl Agent for Slow {
    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async { Ok(AccountStatus {
            installed: true, signed_in: false, label: None, identity: None,
            sign_in_ends_at: None,
            label_describes_method: false, message: None, ended: false, unchecked: false,
        }) })
    }
    fn models(&self, _: bool) -> AdapterCall<'_, Models> { Box::pin(async { Ok(Models::default()) }) }
    fn sign_in(&self, _: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                std::future::pending::<()>().await;
            }
            Ok(Arc::new(Login) as Arc<dyn Attempt>)
        })
    }
    fn shutdown(&self) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
}

impl Adoption for Slow {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool { false }
    fn attach<'a>(&'a self, _: &'a kuvo_agents::accounts::Account, _: Record, _: BTreeMap<String, TurnNote>, _: Controller) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!("no held process") })
    }
}

async fn started(slow: Slow) -> (tempfile::TempDir, ResidentAgents, Provider) {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().join("box")).unwrap();
    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), HashMap::from([
        (AgentKind::Cursor, Arc::new(slow) as Arc<dyn Factory>),
    ])).await.unwrap();
    let provider = agents.roster().all().iter().find(|entry| entry.account.kind == AgentKind::Cursor).unwrap().account.provider();
    (temp, agents, provider)
}

fn browser() -> Request {
    Request { method: "browser".into(), remote: false, browser_return: false }
}

const PAGE: &str = "https://example.invalid/sign-in";

#[tokio::test]
async fn a_sign_in_given_up_while_it_starts_can_be_started_again() {
    let (_temp, agents, provider) = started(Slow::default()).await;
    let ask = || agents.start_sign_in(&provider, browser());
    // Its asker stops waiting (the start's own limit, or Cancel).
    assert!(tokio::time::timeout(Duration::from_millis(300), ask()).await.is_err());
    let again = tokio::time::timeout(Duration::from_secs(5), ask()).await.expect("Try Again must answer");
    assert_eq!(again.map(|started| started.page.url).map_err(|error| error.to_string()), Ok(PAGE.into()));
}

#[tokio::test]
async fn a_start_that_hangs_answers_and_is_cancelled_and_tried_again() {
    let (_temp, agents, provider) = started(Slow::default()).await;
    let ask = || agents.start_sign_in(&provider, browser());
    let first = tokio::time::timeout(Duration::from_secs(8), ask()).await.expect("answered without its page").unwrap();
    assert_eq!(first.page.url, "");
    let Status::Pending { page } = agents.sign_in_status(&provider, &first.id).await.unwrap() else { panic!("it goes on") };
    assert_eq!(page.message.as_deref(), Some("Waiting for Grok Build’s page…"));
    tokio::time::timeout(Duration::from_secs(3), agents.cancel_sign_in(&provider, &first.id)).await.expect("Cancel must answer").unwrap();
    // Straight after each other.
    assert_eq!(ask().await.unwrap().page.url, PAGE);
}

#[tokio::test]
async fn a_new_sign_in_takes_over_from_one_nobody_knows_of_any_more() {
    let (_temp, agents, provider) = started(Slow::default()).await;
    // Started by an app that then closed: its page is never finished, and its number is gone with it.
    let left = tokio::time::timeout(Duration::from_secs(8), agents.start_sign_in(&provider, browser())).await.unwrap().unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), agents.start_sign_in(&provider, browser())).await.expect("it starts").unwrap();
    assert_eq!(next.page.url, PAGE);
    assert!(agents.sign_in_status(&provider, &left.id).await.is_err(), "the one before it is over");
    let last = agents.start_sign_in(&provider, browser()).await.unwrap();
    assert!(matches!(agents.sign_in_status(&provider, &last.id).await.unwrap(), Status::Pending { page } if page.url == PAGE));
}
