use std::io::{self, BufRead, Read as _, Write as _};

use kuvo_setup::seed::{SshSeedCopy, SshSeedReport};
use kuvo_store::home::Home;

/// The copy command runs under the same account reservation as the SCP and join.
pub async fn apply(home: &Home) -> Result<SshSeedReport, kuvo_setup::Error> {
    let mut input = io::stdin().lock();
    let settings = read_phase(&mut input)
        .map_err(|source| failed(home, "reading the SSH copy for", source))?;
    let copy = SshSeedCopy::read(home, &settings)?;
    drop(settings);
    let keys = copy.settings()?;
    // Preserve the two-phase ready handshake for actual provider sign-ins; nothing
    // installs or starts for a copy of settings and integration keys alone.
    let receive = || -> io::Result<Vec<u8>> {
        let mut output = io::stdout().lock();
        output.write_all(b"{\"ready\":true}\n")?;
        output.flush()?;
        drop(output);
        read_phase(&mut input)
    };
    let mut receive = receive;
    if !copy.needs_opencode() {
        let credentials =
            receive().map_err(|source| failed(home, "reading the selected sign-ins at", source))?;
        return copy.import(keys, &credentials).await;
    }
    let installed = kuvo_agents::program_updates::install_opencode(home.root()).await;
    if !installed.installed {
        return Err(failed(
            home,
            "installing OpenCode at",
            io::Error::other(installed.message.unwrap_or_default()),
        ));
    }
    let (engine, server) =
        coordinator(home).map_err(|source| failed(home, "preparing OpenCode at", source))?;
    let copied = engine
        .with_install_engine(async {
            let credentials = receive()?;
            copy.import(keys, &credentials)
                .await
                .map_err(io::Error::other)
        })
        .await;
    server.stop().await;
    copied.map_err(|source| failed(home, "copying the selected sign-ins at", source))
}

fn read_phase(input: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(SshSeedCopy::MAX_BYTES as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "The SSH credential copy stopped before completing this step.",
        ));
    }
    Ok(bytes)
}

pub async fn rollback(home: &Home) -> Result<(), kuvo_setup::Error> {
    let copy = SshSeedCopy::resume_rollback(home)?;
    // (An OpenCode a copy that stopped half way left running goes.)
    if let Some(server) = crate::serve::agents::opencode_server(home.root(), environment(), None) {
        server.running().await;
        server.stop().await;
    }
    copy.rollback()
}

/// The installation's environment, without the account token it was given.
fn environment() -> kuvo_os::platform::Environment {
    std::env::vars_os()
        .filter(|(key, _)| key != "KUVO_SSH_ACCOUNT_TOKEN")
        .collect()
}

/// The engine for the copy, on OpenCode's one server.
fn coordinator(home: &Home) -> io::Result<(kuvo_engine::Engine, kuvo_agents::opencode::Server)> {
    let server = crate::serve::agents::opencode_server(home.root(), environment(), None)
        .ok_or_else(|| io::Error::other("OpenCode isn't set up on this computer."))?;
    let engine = kuvo_engine::Engine::new(home.root().to_owned(), environment())?
        .with_opencode_server(std::sync::Arc::new(crate::serve::agents::OpenCodePort(
            server.clone(),
        )));
    Ok((engine, server))
}

fn failed(home: &Home, action: &'static str, source: io::Error) -> kuvo_setup::Error {
    kuvo_setup::Error::File {
        action,
        path: home.root().into(),
        source,
    }
}
