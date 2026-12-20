//! Exercise the installer's public result with a failing installer in a scratch folder.
use kuvo_agents::{account_rows::facts, accounts::AgentKind, program_updates::Installer};
use kuvo_os::platform::Platform;

#[tokio::test]
async fn failed_install_returns_one_action_without_vendor_output() {
    let home = tempfile::tempdir().unwrap();
    let (installer, terminal) = if cfg!(windows) {
        (
            Installer::PowerShell("Write-Error diagnostic; exit 1"),
            "PowerShell",
        )
    } else {
        (
            Installer::Shell("echo diagnostic >&2 && exit 1"),
            "a terminal",
        )
    };
    let result = kuvo_agents::program_updates::install(
        AgentKind::Codex,
        installer,
        &home.path().join("tmp"),
        home.path(),
        || None,
    )
    .await;
    assert!(!result.installed);
    assert_eq!(
        result.message,
        Some(format!(
            "Couldn’t install Codex. To install it yourself, run “{}” in {terminal}.",
            installer.command()
        ))
    );
}

#[test]
fn accounts_offer_the_installer_for_the_computer_running_the_agent() {
    use AgentKind::*;
    for (kind, url, shell) in [
        (Claude, "claude.ai", "bash"),
        (Codex, "chatgpt.com/codex", "sh"),
        (Grok, "x.ai/cli", "bash"),
        (Antigravity, "antigravity.google/cli", "bash"),
    ] {
        let Some(Installer::PowerShell(command)) = Installer::for_platform(kind, Platform::Windows)
        else {
            panic!("{kind:?} needs a Windows installer");
        };
        assert_eq!(command, format!("irm https://{url}/install.ps1 | iex"));
        let installer = Installer::PowerShell(command);
        assert_eq!(
            installer.invocation(),
            Some((
                "powershell.exe",
                vec!["-NoProfile", "-NonInteractive", "-Command", command]
            ))
        );
        assert_eq!(
            installer.failure(kind.display_name()),
            format!(
                "Couldn’t install {}. To install it yourself, run “{command}” in PowerShell.",
                kind.display_name()
            )
        );
        for platform in [Platform::Mac, Platform::Linux, Platform::Wsl] {
            let Some(Installer::Shell(command)) = Installer::for_platform(kind, platform) else {
                panic!("{kind:?} needs a shell installer");
            };
            assert_eq!(
                Installer::Shell(command).invocation(),
                Some(("/bin/sh", vec!["-c", command]))
            );
            assert_eq!(
                command,
                format!("curl -fsSL https://{url}/install.sh | {shell}")
            );
        }
    }
    for platform in [
        Platform::Windows,
        Platform::Mac,
        Platform::Linux,
        Platform::Wsl,
    ] {
        assert_eq!(Installer::for_platform(Cursor, platform), None);
        let opencode = Installer::for_platform(OpenCode, platform).unwrap();
        if platform == Platform::Windows {
            assert_eq!(opencode, Installer::WindowsOpenCode);
            assert_eq!(opencode.invocation(), None);
            assert_eq!(opencode.command(), "npm install -g @opencode/cli");
        } else {
            assert_eq!(
                opencode,
                Installer::Shell("curl -fsSL https://opencode.ai/v2/install | bash")
            );
        }
    }
    for kind in AgentKind::ALL {
        assert_eq!(
            facts(kind, true).install,
            Installer::for_platform(kind, Platform::current()).map(Installer::command)
        );
    }
}
