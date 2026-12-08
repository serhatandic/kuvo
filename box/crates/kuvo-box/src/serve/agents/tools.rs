//! Kuvo Code's tools and the computer's MCP servers for the coding agents,
//! through the box's tools relay: the servers in the settings for a
//! conversation's folder (with the box's own sign-ins, `kuvo_agents::mcp_oauth`),
//! Kuvo Code's own as the engine's settings start them. What an agent is given of them is its adapter's to ask
//! (`ToolRelay::agent_tools` and `relayed_servers`).

use http::Method;
use kuvo_agents::{
    runtime::Runtime,
    opencode::{Server, server::WeakServer},
    tool_relay::{EngineApi, SettingsServers, ToolPlaces, ToolRelay, ToolSource},
};
use kuvo_engine::Engine;
use serde_json::Value;
use std::{future::Future, io, path::Path, pin::Pin, sync::{Arc, OnceLock}, time::Duration};

pub(in crate::serve) struct EnginePort {
    legacy: Engine,
    opencode: OnceLock<WeakServer>,
}

impl EnginePort {
    pub(in crate::serve) fn attach(&self, server: &Server) {
        let _ = self.opencode.set(server.downgrade());
    }
}

impl EngineApi for EnginePort {
    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        body: Option<Value>,
        wait: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(bound) = self.opencode.get() {
                let server = bound.upgrade().ok_or("OpenCode isn't running.")?;
                let used = server.use_running().await.ok_or("OpenCode isn't running.")?;
                return tokio::time::timeout(wait, used.call(method, path, body.as_ref(), None)).await
                    .map_err(|_| "OpenCode didn't answer in time.".to_owned())?
                    .map_err(|error| error.message);
            }
            self.legacy.call_running(method, path, body.as_ref(), wait).await
        })
    }
}

/// The resident's relay, its address and keys kept in its run folder. Every
/// resident runs in a box home of its own, a Mac's too: Kuvo Code's tools
/// are the program the engine's settings name, and agents reach them through
/// the box's forwarder, which waits for the relay through an update. (A
/// command's server runs as it is until the sandbox has a launcher for it.)
pub(in crate::serve) async fn relay(
    home: &Path,
    engine: Engine,
    mac: bool,
) -> io::Result<(
    ToolRelay,
    Option<Arc<kuvo_services::browser::tools::ToolServer>>,
    Arc<EnginePort>,
)> {
    let places = Arc::new(ToolPlaces::default());
    places.set_program_settings(std::env::var("OPENCODE_CONFIG_CONTENT").ok().as_deref());
    // An explicitly named different program remains supported (including the
    // agent runtime fixtures). The released browser program is replaced here.
    let native = places
        .tools("engine")
        .is_none_or(|program| released_browser(&program.command, &program.args));
    let engine_port = Arc::new(EnginePort { legacy: engine, opencode: OnceLock::new() });
    let host = Arc::new(SettingsServers::new(home.to_owned(), engine_port.clone()));
    let relay = ToolRelay::with_host(Some(home.join("run/agents/relay.json")), places, host)?;
    // It listens from here on, for the agents kept through an update; what they ask of Kuvo's own
    // tools waits until the box has started (`ToolRelay::started`).
    relay.starting();
    relay.set_forwarder(std::env::current_exe().ok());
    relay.watch_tool_catalog(home.join("box/marketplace/mcp-tools-v1.json"));
    let native = if native {
        let server = Arc::new(kuvo_services::browser::tools::ToolServer::new(
            home.to_owned(),
            mac,
        )?);
        relay.set_native(server.clone());
        // OpenCode's one server reaches Kuvo's tools with this key, and one taken up from the box
        // before keeps the key it was given: held from the start, it's kept for it.
        relay.engine_tools().await?;
        Some(server)
    } else {
        None
    };
    Ok((relay, native, engine_port))
}

/// Whether the engine's settings start Kuvo Code's released browser program: named as an
/// argument, or inside the `sh -c` script the released settings start it with
/// (`engine-config tools`). Only another, explicitly named program is kept as it is.
fn released_browser(command: &Path, args: &[std::ffi::OsString]) -> bool {
    std::iter::once(command.as_os_str())
        .chain(args.iter().map(|arg| arg.as_os_str()))
        .any(|part| {
            Path::new(part)
                .file_name()
                .is_some_and(|name| name == "kuvo-browser.js")
                || part
                    .to_string_lossy()
                    .contains("/kuvo-browser.js\"")
        })
}

/// As the resident starts: the relay at once where it was, with the keys of
/// live held conversations. Only a complete inventory can revoke old keys.
pub(in crate::serve) async fn take_up(relay: &ToolRelay, runtime: &Runtime) {
    if let Err(error) = runtime.take_up_tools(relay).await {
        eprintln!("Kuvo could not take up the tools relay: {error}");
        // A partial holder inventory cannot revoke keys. Try again until the
        // inventory is complete, without leaving a task behind on shutdown.
        let (relay, runtime) = (relay.clone(), runtime.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = relay.stopped() => return,
                    () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::AgentToolExpiry, Duration::from_secs(30)) => {}
                }
                tokio::select! {
                    () = relay.stopped() => return,
                    result = runtime.take_up_tools(&relay) => {
                        if result.is_ok() { return; }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, path::Path};

    use super::released_browser;

    #[test]
    fn the_released_settings_start_kuvos_browser_program_through_sh() {
        // What `kuvo-link.js engine-config tools` writes, as a released box's launcher exports it.
        let script = r#"K="$HOME/.kuvo-code"; E="$K/engine/2.2.6/opencode"; KUVO_HOME="$K" BUN_BE_BUN=1 exec "$E" --config=/dev/null --no-env-file "$HOME/.kuvo-code/bin/kuvo-browser.js" mcp"#;
        let args = [OsString::from("-c"), OsString::from(script)];
        assert!(released_browser(Path::new("sh"), &args));
    }

    #[test]
    fn kuvos_browser_program_named_as_an_argument_is_the_released_one() {
        let args = [OsString::from("/home/k/.kuvo-code/bin/kuvo-browser.js"), OsString::from("mcp")];
        assert!(released_browser(Path::new("/home/k/.kuvo-code/engine/2.2.6/opencode"), &args));
    }

    #[test]
    fn another_program_named_in_the_settings_is_kept() {
        let args = [OsString::from("/fixtures/tools.js"), OsString::from("mcp")];
        assert!(!released_browser(Path::new("/usr/bin/node"), &args));
    }
}
