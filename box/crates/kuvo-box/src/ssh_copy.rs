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
    // Nothing installs for a copy of settings and integration keys alone. Provider sign-ins are
    // saved through OpenCode's server, which the copy starts for them and stops after.
    if copy.needs_opencode() {
        let installed = kuvo_agents::program_updates::install_opencode(home.root()).await;
        if !installed.installed {
            return Err(failed(
                home,
                "installing OpenCode at",
                io::Error::other(installed.message.unwrap_or_default()),
            ));
        }
    }
    let ready = || -> io::Result<()> {
        let mut output = io::stdout().lock();
        output.write_all(b"{\"ready\":true}\n")?;
        output.flush()
    };
    let credentials = ready()
        .and_then(|()| read_phase(&mut input))
        .map_err(|source| failed(home, "reading the selected sign-ins at", source))?;
    copy.import(keys, &credentials).await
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

fn failed(home: &Home, action: &'static str, source: io::Error) -> kuvo_setup::Error {
    kuvo_setup::Error::File {
        action,
        path: home.root().into(),
        source,
    }
}
