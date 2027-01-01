//! Accounts' rows take their names from what Usage lists, made for every account at once. Through
//! the real resident and its account index, with stand-in agents that are signed in; the names'
//! source is a stand-in that counts how often it makes them.

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    account_rows::{AccountRows, Versions},
    accounts::{Account, AgentKind},
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct SignedIn(String);

struct Made;

impl Factory for Made {
    fn create(&self, account: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(SignedIn(account.provider().to_string())))
    }
}

impl Adoption for SignedIn {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }
    fn attach<'a>(&'a self, _: &'a Account, _: Record, _: BTreeMap<String, TurnNote>, _: Controller) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!() })
    }
}

impl Agent for SignedIn {
    fn probe_account(&self) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async {
            Ok(AccountStatus {
                installed: true,
                signed_in: true,
                label: Some("sam@example.com".into()),
                identity: Some(format!("mark of {}", self.0)),
                sign_in_ends_at: None,
                label_describes_method: false,
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }
    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }
    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn the_names_are_made_once_for_a_list_however_many_accounts_it_has() {
    let temp = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(temp.path().canonicalize().unwrap().join("box")).unwrap();
    let factories = HashMap::from([(AgentKind::Cursor, Arc::new(Made) as Arc<dyn Factory>)]);
    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories).await.unwrap();
    for label in ["Work", "Home", "Lab"] {
        agents.add(AgentKind::Cursor, Some(label.into())).await.unwrap();
    }
    let rows = AccountRows::new(home.root().to_owned(), agents);
    let made = Arc::new(AtomicUsize::new(0));
    rows.use_plan_names({
        let made = made.clone();
        move || {
            made.fetch_add(1, Ordering::SeqCst);
            Box::new(|provider, mark| {
                assert_eq!(mark, format!("mark of {provider}"));
                Some((format!("named {provider}"), Some("Pro".into())))
            })
        }
    });
    let listed = rows.list_deferred(Versions::Known).await;
    let named: Vec<_> = listed.iter().map(|row| (row["id"].as_str().unwrap(), row["metadata"]["accountName"].as_str().unwrap(), row["metadata"]["plan"].as_str().unwrap())).collect();
    assert_eq!(named.len(), 4);
    for (id, name, plan) in named {
        assert_eq!((name, plan), (format!("named {id}").as_str(), "Pro"));
    }
    assert_eq!(made.load(Ordering::SeqCst), 1);
    rows.list_deferred(Versions::Known).await;
    assert_eq!(made.load(Ordering::SeqCst), 2, "as they are at the next list");
}
