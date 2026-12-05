use std::io::{self, BufRead, Read as _, Write as _};

use kuvo_setup::seed::{SshSeedCopy, SshSeedReport};
use kuvo_store::home::Home;

/// The copy command runs under the same account reservation as the SCP and join. It says each step
/// as it starts it (`{"step":…}`), so that what fails shows under its own step: installing OpenCode,
/// starting it, then copying the keys and settings; then it's ready for the sign-ins.
pub async fn apply(home: &Home) -> Result<SshSeedReport, kuvo_setup::Error> {
    let mut input = io::stdin().lock();
    let settings = read_phase(&mut input)
        .map_err(|source| failed(home, "reading the SSH copy for", source))?;
    let copy = SshSeedCopy::read(home, &settings)?;
    drop(settings);
    // Nothing installs or starts for a copy of settings and integration keys alone. Provider
    // sign-ins are saved through OpenCode's own sign-in service, which the copy starts for them
    // before they're sent and stops after.
    let opencode = if copy.needs_opencode() {
        say(home, "{\"step\":\"engine\"}")?;
        let installed = kuvo_agents::program_updates::install_opencode(home.root()).await;
        if !installed.installed {
            return Err(failed(
                home,
                "installing OpenCode at",
                io::Error::other(installed.message.unwrap_or_default()),
            ));
        }
        say(home, "{\"step\":\"starting\"}")?;
        Some(copy.start_opencode().await?)
    } else {
        None
    };
    let copied = async {
        say(home, "{\"step\":\"seeding\"}")?;
        let keys = copy.settings()?;
        say(home, "{\"ready\":true}")?;
        let credentials = read_phase(&mut input)
            .map_err(|source| failed(home, "reading the selected sign-ins at", source))?;
        copy.import(keys, &credentials, opencode.as_ref()).await
    }
    .await;
    if let Some(opencode) = opencode {
        opencode.close().await;
    }
    copied
}

/// One line to the adding computer.
fn say(home: &Home, line: &str) -> Result<(), kuvo_setup::Error> {
    let mut output = io::stdout().lock();
    output
        .write_all(line.as_bytes())
        .and_then(|()| output.write_all(b"\n"))
        .and_then(|()| output.flush())
        .map_err(|source| failed(home, "answering the SSH copy at", source))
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

/// How many of the sign-ins the add copied stay in the computer's own OpenCode: removing them is
/// tried first, and the keys and settings go whatever it says.
pub async fn rollback(home: &Home) -> Result<usize, kuvo_setup::Error> {
    let copy = SshSeedCopy::resume_rollback(home)?;
    // (An OpenCode a copy that stopped half way left running goes.)
    if let Some(server) = crate::serve::agents::opencode_server(home.root(), environment(), None) {
        server.running().await;
        server.stop().await;
    }
    let kept = copy.remove_copied_sign_ins().await?;
    copy.rollback()?;
    Ok(kept)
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
