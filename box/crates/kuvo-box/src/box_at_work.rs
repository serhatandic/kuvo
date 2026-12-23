//! What's at work here and on the other enrolled computers, for the Helper menu.

mod tray;
mod visibility;
use futures_util::StreamExt;
use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use kuvo_engine::{Engine, LocalSessions};
use kuvo_peers::{lists::LocalList, setup_lists::Reader};
use kuvo_protocol::routes::{
    get_kuvo_box_at_work as read, get_kuvo_box_at_work_events as events,
    types::{
        GetKuvoBotsStatus200ElsewhereItemKind as Kind,
        GetKuvoBoxAtWorkStatus200ComputersItem as Computer,
        GetKuvoBoxAtWorkStatus200Waiting as Waiting,
        GetKuvoComputersStatus200ComputersItemReach as Reach,
    },
};
use kuvo_server::{Access, JsonLine, Registry, RouteReply};
use kuvo_services::limits_menu::MenuLimits;
use kuvo_store::background;
use kuvo_work::{bots::here::BotHere, wakes::folder::names, work::watch::told};
use tokio_util::sync::CancellationToken;

const MOST_NAMED: usize = 20;
const WATCHED: &[&str] = &[
    "work/background.json",
    "peer-agents.json",
    "peer-reach.json",
    "reach-again.json",
    "work-queue/queues",
    "mac-link.json",
    #[cfg(feature = "agent-runtime-fixture")]
    "plan-limit-rows-fixture.json",
];

struct Menu {
    home: PathBuf,
    applies: bool,
    is_mac: bool,
    engine: Engine,
    peers: Reader,
    limits: MenuLimits,
    /// The list as last read: read again, only its changed rows are (#5263).
    followed: std::sync::Mutex<Option<LocalList>>,
}

fn title(text: &str) -> Option<String> {
    let text = text
        .split(|c: char| c == '\u{feff}' || c.is_whitespace() && c != '\u{85}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut units = 0;
    let shortened = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 200
        })
        .collect::<String>();
    (!shortened.is_empty()).then_some(shortened)
}

impl Menu {
    async fn read(
        &self,
        sessions: &mut LocalSessions,
        cancel: &CancellationToken,
    ) -> Result<(read::Status200, Option<u64>), kuvo_server::Refusal> {
        let (catalog, waiting) = self.engine.waiting_snapshot(sessions, cancel).await?;
        let list = {
            let mut followed = self.followed.lock().expect("the list followed");
            *followed = LocalList::follow(followed.as_ref(), &catalog);
            followed.clone().unwrap_or_default()
        };
        let working = list.working();
        let working_ids: HashSet<_> = working.iter().map(|(id, _)| id.as_str()).collect();
        let working_count = working.len();
        let run = self.home.join("run");
        let (background, background_due) = background::active_sessions_until(&run, told::now());
        let background = background.iter()
            .filter(|id| !working_ids.contains(id.as_str()))
            .count();
        let folder = self.home.join("bots");
        let bots: Vec<_> = names(&folder)
            .into_iter()
            .filter_map(|id| BotHere::read(&folder, &id))
            .collect();
        let view = self.peers.view();
        let bot_name = |id: &str, facts: &kuvo_peers::lists::Facts| {
            LocalList::work_bot(
                id,
                facts,
                bots.iter().map(|bot| (bot.id.as_str(), bot.session.as_str(), bot.name())),
            )
            .or_else(|| view.peer_work_bot(facts))
        };
        let sessions: Vec<_> = working
            .into_iter()
            .take(MOST_NAMED)
            .map(|(id, facts)| {
                let mut row = list.work_session(id, facts, bot_name(id, facts));
                row.title = facts.title.as_deref().and_then(title);
                row
            })
            .collect();
        let mut asking = list.asking(bot_name);
        let asking_count = asking.len();
        asking.truncate(MOST_NAMED);
        let key = view
            .roster
            .here
            .as_ref()
            .map(|key| kuvo_wire::keys::encode(key))
            .unwrap_or_default();
        #[cfg(feature = "agent-runtime-fixture")]
        if let Some(rows) = kuvo_store::files::text_of(&run.join("plan-limit-rows-fixture.json"))
            .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(&text).ok())
        {
            self.limits.publish(&rows, told::now());
        }
        let rings = self.limits.rings();
        let name = if self.is_mac {
            kuvo_services::mac_app::legacy_name(&self.home)
                .map(|name| kuvo_peers::calls::plain(&name, usize::MAX))
                .filter(|name| !name.is_empty())
        } else {
            None
        }
        .unwrap_or_else(|| view.roster.name.clone());
        let mut computers = vec![Computer {
            key,
            name,
            kind: if self.is_mac {
                Kind::Mac
            } else {
                Kind::Machine
            },
            here: Some(Default::default()),
            reach: Reach::Connected,
            working: Some(working_count.into()),
            waiting: Some(asking_count.into()),
            sessions: sessions.clone(),
            asking: asking.clone(),
            rings: vec![],
        }];
        computers.extend(view.helper_peers(&run, self.peers.now()));
        for computer in &mut computers {
            computer.rings = rings
                .iter()
                .filter(|row| row.on(&computer.key, computer.here.is_some()))
                .map(|row| row.rings.clone())
                .collect();
        }
        Ok((read::Status200 {
            applies: self.applies,
            working: working_count.into(),
            sessions,
            asking,
            waiting: Waiting {
                sessions: waiting.sessions,
                bots: waiting.bots,
                queue: waiting.queue,
            },
            background: background.into(),
            busy: working_count != 0 || background != 0,
            rings: rings.iter().map(|row| row.rings.clone()).collect(),
            computers: Some(computers),
        }, background_due))
    }
}

pub fn applies(home: &Path, is_mac: bool) -> bool {
    cfg!(target_os = "macos") && kuvo_services::config::is_own_home_mac(home, is_mac)
}

/// Whether Kuvo is stopped here until it's opened again: on a Mac run by Kuvo Helper, and beside the
/// installed app on Windows and Linux.
pub fn stops(home: &Path, is_mac: bool) -> bool {
    applies(home, is_mac) || tray::installed(home).is_some()
}

pub fn register(
    routes: &mut Registry,
    home: &Path,
    is_mac: bool,
    engine: Engine,
    sessions: LocalSessions,
    peers: Reader,
    limits: MenuLimits,
) -> Option<tokio::task::JoinHandle<()>> {
    let menu = Arc::new(Menu {
        home: home.to_owned(),
        applies: applies(home, is_mac),
        is_mac: is_mac
            || kuvo_services::config::started_by_mac_app(home),
        engine,
        peers,
        limits,
        followed: std::sync::Mutex::default(),
    });
    let source = sessions.clone();
    let here = menu.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let menu = here.clone();
        let mut list = source.clone();
        async move {
            menu.engine.queue_items_ready()?;
            Ok(RouteReply::json::<200>(
                menu.read(&mut list, &call.cancel).await?.0,
            ))
        }
    });
    let visibility = visibility::register(routes, home);
    let native = tray::start(home, visibility, menu.clone(), sessions.clone());
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let menu = menu.clone();
        let list = sessions.clone();
        async move {
            menu.engine.queue_items_ready()?;
            let stream = menu.follow(list, call.cancel);
            Ok(RouteReply::ndjson::<200>(stream.map(JsonLine::new)))
        }
    });
    native
}

impl Menu {
    fn follow(
        self: Arc<Self>,
        mut list: LocalSessions,
        cancel: CancellationToken,
    ) -> impl futures_core::Stream<Item = read::Status200> + Send + 'static {
        let menu = self;
        let mut peers = menu.peers.clone();
        let mut limits = menu.limits.subscribe();
        menu.limits.requested();
        async_stream::stream! {
            let mut last = None;
            let run = menu.home.join("run");
            let hub = kuvo_os::watch::WatchHub::default();
            let mut files = kuvo_os::watch::FileSet::new(hub.clone());
            files.set_targets(WATCHED.iter().filter(|name| **name != "work-queue/queues").map(|name| run.join(name)).collect(), vec![(run.join("work-queue/queues"), false)]);
            let mut queue_edits = kuvo_work::queue::outside_changes();
            let mut bots = kuvo_os::watch::FileSet::new(hub);
            bots.set_child_files(menu.home.join("bots"), ["bot.json", "session"]);
            loop {
                let Ok((current, background_due)) = menu.read(&mut list, &cancel).await else { break };
                if last.as_ref() != Some(&current) {
                    yield current.clone();
                    last = Some(current);
                }
                let now = told::now();
                let peer_now = peers.now();
                let peer_due = peers.view().next_helper_change(&run, peer_now)
                    .map(|at| now.saturating_add(at.saturating_sub(peer_now).max(0) as u64));
                let due = peer_due.into_iter().chain(background_due).min();
                tokio::select! {
                    changed = list.changed_beyond_moments() => if !changed { break; },
                    changed = peers.changed() => if changed.is_err() { break; },
                    changed = limits.changed() => if changed.is_err() { break; },
                    _ = files.changed() => {},
                    _ = queue_edits.changed() => {},
                    _ = bots.changed() => {},
                    () = cancel.cancelled() => break,
                    _ = async { match due {
                        Some(at) => timer_fires::sleep(Timer::WorkAtWorkFollow, Duration::from_millis(at.saturating_sub(told::now()).max(1))).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderMap, Method, StatusCode};
    use http_body_util::BodyExt;
    use kuvo_engine::{
        AgentAsk, AgentSessionRead, AgentSessionRow, AgentSessionSource, AgentWaiting,
    };
    use kuvo_peers::{
        directory::{Member, Roster},
        session::ComputerKind,
        setup_lists::{ResidentPeers, system_clock},
    };
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
    use serde_json::{Value, json};
    use tokio::sync::watch;

    /// The external coding agent's session inventory and one pending question. The engine list,
    /// project settings, bot descriptions, route and JSON answer are all real.
    struct AgentFixture {
        directory: PathBuf,
        unnamed: PathBuf,
        bot_folder: PathBuf,
        waiting: watch::Sender<Arc<Vec<AgentWaiting>>>,
    }

    impl AgentSessionSource for AgentFixture {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async {
                let row = |id, title, directory: &Path, metadata| AgentSessionRow {
                    header: json!({
                        "id":id,"title":title,"location":{"directory":directory},
                        "time":{"created":1,"updated":2},"metadata":metadata,
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    running: true,
                };
                // Project work names the delegating bot in by.bot. A top-level
                // kuvo.bot marks the bot's own conversation.
                Ok(vec![
                    row(
                        "ses_work",
                        "Project work",
                        &self.directory,
                        json!({"kuvo":{"by":{"bot":"bot_scout"}}}),
                    ),
                    row(
                        "ses_wait",
                        "Project question",
                        &self.directory,
                        json!({"kuvo":{"by":{"bot":"bot_scout"}}}),
                    ),
                    row("ses_bot", "Scout", &self.bot_folder, json!({})),
                    row(
                        "ses_remote",
                        "Remote bot's work",
                        &self.unnamed,
                        json!({"kuvo":{"by":{"bot":"bot_remote"}}}),
                    ),
                ])
            })
        }

        fn waiting(&self) -> Option<watch::Receiver<Arc<Vec<AgentWaiting>>>> {
            Some(self.waiting.subscribe())
        }
    }

    #[tokio::test]
    async fn menu_bar_shows_local_project_and_bot_names_on_working_and_waiting_sessions() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let directory = home.join("project");
        let bot_folder = home.join("bots/bot_scout");
        let unnamed = home.join("unnamed");
        std::fs::create_dir_all(&unnamed).unwrap();
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::create_dir_all(&bot_folder).unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        std::fs::write(
            home.join("box/projects.json"),
            json!({
                "projects":[{"directory":directory,"name":"Named project"},{"directory":unnamed}]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            bot_folder.join("bot.json"),
            json!({
                "kuvo":1,"id":"bot_scout","name":"Scout"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(bot_folder.join("session"), "ses_bot").unwrap();
        let other = [2; 32];
        let at = system_clock();
        std::fs::create_dir_all(home.join("run")).unwrap();
        std::fs::write(home.join("run/peer-agents.json"), json!({
            (kuvo_wire::keys::encode(&other)): {
                "at":at,"heard":at,"list":[
                    {"session":"ses_remotebot","id":"bot_remote","kind":"bot","name":"Remote Scout"}
                ]
            }
        }).to_string()).unwrap();
        let source = Arc::new(AgentFixture {
            directory,
            unnamed,
            bot_folder,
            waiting: watch::channel(Arc::new(vec![AgentWaiting {
                id: "per_question".into(),
                session: "ses_wait".into(),
                at: 1_700_000_000_000,
                ask: AgentAsk::Question,
            }]))
            .0,
        });
        let engine = Engine::new(home.to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(source);
        let peers = ResidentPeers::start(
            home,
            Roster {
                here: None,
                main: None,
                name: "Fixture".into(),
                members: vec![Member {
                    id: None,
                    key: other,
                    address: None,
                    name: "Other fixture".into(),
                    kind: ComputerKind::Machine,
                }],
            },
            None,
            None,
            Arc::new(system_clock),
        )
        .await
        .unwrap();
        let mut routes = Registry::new();
        let sessions = engine.register(&mut routes);
        let _native = register(
            &mut routes,
            home,
            false,
            engine,
            sessions,
            peers.reader(),
            MenuLimits::default(),
        );
        let dispatcher = routes.build(LineTiming::default());
        let response = dispatcher
            .dispatch(
                DispatchRequest {
                    method: Method::GET,
                    path: "kuvo/box/at-work".into(),
                    headers: HeaderMap::new(),
                    body: Default::default(),
                    caller: Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        internal: false,
                    }),
                },
                CancellationToken::new(),
            )
            .await;
        assert_eq!(response.status, StatusCode::OK);
        let bytes = response.body.collect().await.unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            answer["sessions"],
            json!([
                {"id":"ses_bot","title":"Scout","bot":"Scout"},
                {"id":"ses_remote","title":"Remote bot's work","project":"unnamed","bot":"Remote Scout"},
                {"id":"ses_work","title":"Project work","project":"Named project","bot":"Scout"},
            ])
        );
        assert_eq!(
            answer["asking"],
            json!([
                {"id":"ses_wait","title":"Project question","project":"Named project","bot":"Scout","asks":"has a question for you"},
            ])
        );
        assert_eq!(answer["computers"][0]["sessions"], answer["sessions"]);
        assert_eq!(answer["computers"][0]["asking"], answer["asking"]);
    }
}
