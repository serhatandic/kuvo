//! Kuvo's tools by HTTP, for tests that speak it themselves: an address of the test's own that goes
//! on to the relay's socket, as the program an agent starts does.
#![allow(dead_code)]

use kuvo_agents::{tool_forwarder::{KEY, SERVER, SOCKET}, tool_relay::{ComputerServers, Holder, RelayedServer, RelayedTools, ServerProgram, ToolRelay}};
use kuvo_os::ipc::{Channel, Endpoint};
use std::{ops::Deref, path::{Path, PathBuf}, time::Duration};

/// A relay with a folder of its own, gone with it.
pub struct Bench {
    relay: ToolRelay,
    _home: tempfile::TempDir,
}

impl Deref for Bench {
    type Target = ToolRelay;
    fn deref(&self) -> &ToolRelay { &self.relay }
}

pub fn bench(relay: impl FnOnce(PathBuf) -> std::io::Result<ToolRelay>) -> Bench {
    let home = tempfile::tempdir().unwrap();
    let relay = relay(run_folder(home.path())).unwrap();
    relay.set_forwarder(Some("kuvo-box".into()));
    Bench { relay, _home: home }
}

/// A run folder as a resident leaves it: its pipes on Windows are named by the key there. The
/// relay's record in it.
pub fn run_folder(home: &Path) -> PathBuf {
    let record = home.join("run/agents/relay.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(home.join("run/socket.key"), "ab".repeat(32)).unwrap();
    record
}

/// An address that goes on to `relay`'s socket.
pub async fn address(relay: &ToolRelay) -> String {
    let env = relay.forwarder_env("", Duration::ZERO).unwrap();
    let socket = env.iter().find(|(name, _)| *name == SOCKET).unwrap().1.clone();
    let endpoint = Endpoint::told(Path::new(&socket), Channel::Tools).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut from, _)) = listener.accept().await {
            let endpoint = endpoint.clone();
            tokio::spawn(async move {
                if let Ok(mut to) = endpoint.connect().await {
                    let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
                }
            });
        }
    });
    at
}

#[derive(Clone)]
pub struct Tools {
    pub url: String,
    pub authorization: String,
    pub timeout: Duration,
}

pub async fn reach(relay: &ToolRelay, tools: RelayedTools) -> Tools {
    Tools { url: address(relay).await, authorization: tools.authorization, timeout: tools.timeout }
}

pub async fn tools(relay: &ToolRelay, session: &str, holder: Holder) -> Tools {
    reach(relay, relay.relayed_tools(session, holder).await.unwrap().unwrap()).await
}

#[derive(Clone)]
pub struct Server {
    pub name: String,
    pub url: String,
    pub authorization: String,
    pub timeout: Duration,
    pub program: Option<ServerProgram>,
}

pub async fn servers(relay: &ToolRelay, session: &str, holder: Holder, directory: &Path, found: &ComputerServers, brief: bool) -> Vec<Server> {
    let given = relay.relayed_servers(session, holder, directory, found, brief).await.unwrap();
    let at = address(relay).await;
    given.into_iter().zip(&found.servers).map(|(RelayedServer { name, program }, server)| Server {
        name,
        url: format!("{at}/{}", program.env[SERVER]),
        authorization: program.env[KEY].clone(),
        timeout: server.timeout,
        program: Some(program),
    }).collect()
}
