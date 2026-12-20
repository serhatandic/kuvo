//! The command offered in Accounts is the command we give the user's installer.
//! Cursor ships as an SDK. OpenCode on Windows uses the verified native download.

use crate::accounts::AgentKind;
use kuvo_os::platform::Platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installer {
    Shell(&'static str),
    PowerShell(&'static str),
    WindowsOpenCode,
}

impl Installer {
    pub fn for_platform(kind: AgentKind, platform: Platform) -> Option<Self> {
        use AgentKind::*;
        Some(match (kind, platform) {
            (Cursor, _) => return None,
            (Claude, Platform::Windows) => {
                Self::PowerShell("irm https://claude.ai/install.ps1 | iex")
            }
            (Codex, Platform::Windows) => {
                Self::PowerShell("irm https://chatgpt.com/codex/install.ps1 | iex")
            }
            (Grok, Platform::Windows) => Self::PowerShell("irm https://x.ai/cli/install.ps1 | iex"),
            (Antigravity, Platform::Windows) => {
                Self::PowerShell("irm https://antigravity.google/cli/install.ps1 | iex")
            }
            (OpenCode, Platform::Windows) => Self::WindowsOpenCode,
            (Claude, _) => Self::Shell("curl -fsSL https://claude.ai/install.sh | bash"),
            (Codex, _) => Self::Shell("curl -fsSL https://chatgpt.com/codex/install.sh | sh"),
            (Grok, _) => Self::Shell("curl -fsSL https://x.ai/cli/install.sh | bash"),
            (Antigravity, _) => {
                Self::Shell("curl -fsSL https://antigravity.google/cli/install.sh | bash")
            }
            (OpenCode, _) => Self::Shell("curl -fsSL https://opencode.ai/v2/install | bash"),
        })
    }

    pub fn here(kind: AgentKind) -> Option<Self> {
        Self::for_platform(kind, Platform::current())
    }

    /// The script and its interpreter, or a native download without a shell.
    pub fn invocation(self) -> Option<(&'static str, Vec<&'static str>)> {
        match self {
            Self::PowerShell(command) => Some((
                "powershell.exe",
                vec!["-NoProfile", "-NonInteractive", "-Command", command],
            )),
            Self::Shell(command) => Some(("/bin/sh", vec!["-c", command])),
            Self::WindowsOpenCode => None,
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Shell(command) | Self::PowerShell(command) => command,
            Self::WindowsOpenCode => "npm install -g @opencode/cli",
        }
    }

    pub fn failure(self, name: &str) -> String {
        let terminal = match self {
            Self::Shell(_) => "a terminal",
            Self::PowerShell(_) => "PowerShell",
            Self::WindowsOpenCode => "PowerShell with npm installed",
        };
        format!(
            "Couldn’t install {name}. To install it yourself, run “{}” in {terminal}.",
            self.command()
        )
    }
}
