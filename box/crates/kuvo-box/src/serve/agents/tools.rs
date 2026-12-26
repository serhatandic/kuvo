//! Kuvo's tools and the computer's MCP servers for the coding agents,
//! through the box's tools relay: the servers in the settings for a
//! conversation's folder (with the box's own sign-ins, `kuvo_agents::mcp_oauth`),
//! Kuvo's own as the engine's settings start them. What an agent is given of them is its adapter's to ask
//! (`ToolRelay::agent_tools` and `relayed_servers`).

use http::Method;
use kuvo_agents::{
    runtime::Runtime,
    opencode::{Server, server::WeakServer},
    tool_relay::{EngineApi, SettingsServers, ToolPlaces, ToolRelay, ToolSource},
};
use kuvo_engine::Engine;
use serde_json::Value;
use std::{ffi::OsString, future::Future, io, path::Path, pin::Pin, sync::{Arc, OnceLock}, time::Duration};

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
                let used = server.use_any_running().await.ok_or("OpenCode isn't running.")?;
                return tokio::time::timeout(wait, used.call(method, path, body.as_ref(), None)).await
                    .map_err(|_| "OpenCode didn't answer in time.".to_owned())?
                    .map_err(|error| error.message);
            }
            self.legacy.call_running(method, path, body.as_ref(), wait).await
        })
    }
}

/// The resident's relay, its keys kept in its run folder. Every
/// resident runs in a box home of its own, a Mac's too: Kuvo's tools
/// are the program the engine's settings name, and agents reach them through
/// the box's forwarder, which waits for the relay through an update. (A
/// command's server runs as it is until the sandbox has a launcher for it.)
pub(in crate::serve) async fn relay(
    home: &Path,
    engine: Engine,
    mac: bool,
    reserved: Option<kuvo_agents::tool_relay::Reserved>,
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
    let relay = ToolRelay::with_host(home.join("run/agents/relay.json"), places, host)?;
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
        Some(server)
    } else {
        None
    };
    if reserved.is_some() {
        relay.listen(reserved).await?;
    }
    if native.is_some() {
        // OpenCode's one server reaches Kuvo's tools with this key, and one taken up from the box
        // before keeps the key it was given: held from the start, it's kept for it.
        relay.engine_tools().await?;
    }
    Ok((relay, native, engine_port))
}

/// Whether the engine's settings start Kuvo's released browser program for its tools: a
/// runtime given `…/kuvo-browser.js mcp` (after its own options), directly or as the program the
/// `sh -c` script the released settings start it with ends by `exec`ing (`engine-config tools`).
/// The script is read as the shell would split it into words, never searched as text. Only
/// another, explicitly named program is kept as it is.
fn released_browser(command: &Path, args: &[OsString]) -> bool {
    let shell = command
        .file_name()
        .is_some_and(|name| ["sh", "bash", "dash", "zsh"].iter().any(|shell| name == *shell));
    match args {
        [flag, script, ..] if shell && flag == "-c" => script
            .to_str()
            .and_then(exec_words)
            .is_some_and(|words| runs_browser(&words.iter().map(OsString::from).collect::<Vec<_>>())),
        _ => runs_browser(&std::iter::once(command.as_os_str().to_owned()).chain(args.iter().cloned()).collect::<Vec<_>>()),
    }
}

/// `words` (a program and its arguments) run the browser program's tools: the program itself is
/// `kuvo-browser.js`, or the first argument after the runtime's options is; then `mcp`.
fn runs_browser(words: &[OsString]) -> bool {
    let named = |word: &OsString| Path::new(word).file_name().is_some_and(|name| name == "kuvo-browser.js");
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let mut rest = args.iter().skip_while(|arg| arg.to_string_lossy().starts_with('-'));
    let script = if named(program) { Some(program) } else { rest.next() };
    script.is_some_and(named) && rest.next().is_some_and(|arg| arg == "mcp")
}

/// The words of the command a POSIX shell script ends by `exec`ing (quotes taken away, nothing
/// expanded): `K=…; E=…; KUVO_HOME="$K" exec "$E" … mcp` gives `$E … mcp`. None when its last
/// command isn't an `exec`, or its quoting is unfinished.
fn exec_words(script: &str) -> Option<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut chars = script.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let text = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => text.push(c),
                    }
                }
            }
            '"' => {
                let text = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => text.push(c),
                            '\n' => {}
                            c => text.extend(['\\', c]),
                        },
                        c => text.push(c),
                    }
                }
            }
            '\\' => match chars.next()? {
                '\n' => {}
                c => word.get_or_insert_default().push(c),
            },
            ';' | '&' | '|' | '\n' | ' ' | '\t' => {
                let command = commands.last_mut()?;
                command.extend(word.take());
                if c != ' ' && c != '\t' && !command.is_empty() {
                    commands.push(Vec::new());
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    let mut last = commands.pop()?;
    last.extend(word);
    if last.is_empty() {
        last = commands.pop()?;
    }
    let assignment = |word: &String| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        })
    };
    let mut words = last.into_iter().skip_while(assignment);
    (words.next()? == "exec").then(|| words.collect())
}

/// How soon it's tried again when not every agent could be read.
const UNREAD: Duration = Duration::from_secs(30);
/// How often it's looked whether an agent from before the update still runs.
const TOLD: Duration = Duration::from_secs(10 * 60);

/// As the resident starts: the relay at once where it was, with the keys of
/// live held conversations. Only a complete inventory can revoke old keys.
pub(in crate::serve) async fn take_up(relay: &ToolRelay, runtime: &Runtime) {
    let again = |result: io::Result<()>, relay: &ToolRelay| match result {
        // A partial holder inventory cannot revoke keys. Try again until the
        // inventory is complete, without leaving a task behind on shutdown.
        Err(error) => {
            eprintln!("Kuvo could not take up the tools relay: {error}");
            Some(UNREAD)
        }
        // (The old port closes with the last of them.)
        Ok(()) => relay.told_port().map(|_| TOLD),
    };
    let Some(mut wait) = again(runtime.take_up_tools(relay).await, relay) else { return };
    let (relay, runtime) = (relay.clone(), runtime.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = relay.stopped() => return,
                () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::AgentToolExpiry, wait) => {}
            }
            tokio::select! {
                () = relay.stopped() => return,
                result = runtime.take_up_tools(&relay) => match again(result, &relay) {
                    Some(next) => wait = next,
                    None => return,
                }
            }
        }
    });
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

    #[test]
    fn a_script_that_only_mentions_kuvos_browser_program_is_another_program() {
        // Its text has `/kuvo-browser.js"`, but what it starts is the fixture's own tools.
        let script = r#"exec node /fixtures/tools.js mcp --log "/tmp/kuvo-browser.js""#;
        let args = [OsString::from("-c"), OsString::from(script)];
        assert!(!released_browser(Path::new("sh"), &args));
        let script = r#"echo "$HOME/.kuvo-code/bin/kuvo-browser.js" mcp; exec node /fixtures/tools.js mcp"#;
        let args = [OsString::from("-c"), OsString::from(script)];
        assert!(!released_browser(Path::new("sh"), &args));
        // Named as an argument, but not the program the runtime runs.
        let args = ["/fixtures/tools.js", "--log", "/tmp/kuvo-browser.js", "mcp"].map(OsString::from);
        assert!(!released_browser(Path::new("/usr/bin/node"), &args));
    }

    #[test]
    fn the_released_program_is_known_however_the_script_quotes_it() {
        for script in [
            r#"K="$HOME/.kuvo-code"; exec "$K/engine/2.2.6/opencode" --config=/dev/null '/home/k/.kuvo-code/bin/kuvo-browser.js' mcp"#,
            "K=$HOME/.kuvo-code\nexec $K/engine/2.2.6/opencode $K/bin/kuvo-browser.js mcp\n",
            r#"cd "$HOME" && BUN_BE_BUN=1 exec opencode "/home/k/My Files/kuvo-browser.js" mcp"#,
        ] {
            let args = [OsString::from("-c"), OsString::from(script)];
            assert!(released_browser(Path::new("/bin/sh"), &args), "{script}");
        }
    }
}
