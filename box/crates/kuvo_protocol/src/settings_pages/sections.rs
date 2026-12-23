//! The sections a box lists its settings in (`kuvo/settings`), in its order: each one's title, the
//! group and icon it's listed under, its line, the words it's found by, and the computer's tab a
//! client draws it on.

/// A section as a box lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Described {
    pub id: &'static str,
    /// Its title (This Computer's is the computer's own, for who asks).
    pub title: &'static str,
    pub group: &'static str,
    pub icon: &'static str,
    pub line: &'static str,
    pub keywords: &'static [&'static str],
    /// The computer's tab a client draws it on; none for what's the setup's (drawn on a topic) or
    /// what a client draws elsewhere (archived sessions; skills and servers, in Marketplace).
    pub tab: Option<&'static str>,
}

/// Every section a box has, in its order. (`kuvo/settings` doesn't list Skills and MCP Servers,
/// which a client draws in Marketplace, and what's away, on each of those computers' own page.)
pub const SECTIONS: [Described; 24] = [
    Described {
        id: "clock",
        title: "Clock",
        group: "General",
        icon: "clock",
        line: "Your time zone, which bots' wake-ups and times of day go by.",
        keywords: &["time zone", "timezone", "clock", "wake-ups", "schedule", "travel"],
        tab: None,
    },
    Described {
        id: "instructions",
        title: "Instructions for Every Session",
        group: "General",
        icon: "message",
        line: "What every coding agent is told as a session starts.",
        keywords: &["instructions", "rules", "agents.md", "claude.md", "prompt", "every session"],
        tab: None,
    },
    Described {
        id: "activity",
        title: "Activity Card",
        group: "General",
        icon: "sparkle",
        line: "What the card over a conversation shows.",
        keywords: &["activity", "card", "context", "wake-ups", "outputs", "subagents", "side chats", "processes"],
        tab: None,
    },
    Described {
        id: "conversations",
        title: "Conversations",
        group: "Agents & Tools",
        icon: "message",
        line: "When supported agents summarize long conversations on this computer, and whether they suggest bots.",
        keywords: &["context", "tokens", "compact", "summarize", "suggest", "bots"],
        tab: Some("agents"),
    },
    Described {
        id: "permissions",
        title: "Permissions",
        group: "Agents & Tools",
        icon: "shield",
        line: "The mode new sessions start in on this computer.",
        keywords: &["mode", "new sessions", "accept edits", "approval", "full access", "ask first"],
        tab: Some("permissions"),
    },
    Described {
        id: "rules",
        title: "What Agents May Do",
        group: "Agents & Tools",
        icon: "shield",
        line: "What agents may do without asking, on every computer.",
        keywords: &["permissions", "rules", "approval", "allow", "don't allow", "ask first", "also allowed"],
        tab: None,
    },
    Described {
        id: "browser",
        title: "Browser",
        group: "System",
        icon: "globe",
        line: "The browser's search engine, and offering to save sign-ins, on every computer.",
        keywords: &["search engine", "google", "duckduckgo", "sign-ins", "passwords", "never offered"],
        tab: None,
    },
    Described {
        id: "computer",
        title: "This Computer",
        group: "System",
        icon: "computer",
        line: "What needs you here, how much is free, and whether it stays awake while agents work.",
        keywords: &["restart", "remove", "uninstall", "rename", "sleep", "awake", "battery", "other computers", "start work", "kuvo helper", "screen recording", "accessibility", "full disk access", "macos"],
        tab: Some("overview"),
    },
    Described {
        id: "git",
        title: "Git",
        group: "Projects",
        icon: "branch",
        line: "How sessions' branches are named, and commit messages and pull requests are written.",
        keywords: &["branch prefix", "worktree", "commit", "pull request", "instructions"],
        tab: None,
    },
    Described {
        id: "worktrees",
        title: "New Projects",
        group: "Projects",
        icon: "folder",
        line: "Where projects your bots make go.",
        keywords: &["projects", "folder"],
        tab: Some("projects"),
    },
    Described {
        id: "storage",
        title: "Storage",
        group: "System",
        icon: "drive",
        line: "How much is free on this computer, what can go to make room, and where new worktrees go.",
        keywords: &["disk", "space", "free", "full", "size", "clear", "clean up", "make room", "worktrees", "worktree folder", "branches", "merged", "put away", "remove", "unused", "old sessions", "archived", "delete", "older versions", "outputs", "copies", "downloads", "folder"],
        tab: Some("storage"),
    },
    Described {
        id: "archived",
        title: "Archived Sessions",
        group: "System",
        icon: "archive",
        line: "Sessions out of the sidebar, still searchable; bring them back or delete them.",
        keywords: &["archive", "unarchive", "delete", "sessions"],
        tab: None,
    },
    Described {
        id: "new-sessions",
        title: "New Sessions",
        group: "Agents & Tools",
        icon: "sparkle",
        line: "The agent and thinking a new session starts with, on every computer.",
        keywords: &["new sessions", "default", "agent", "thinking", "effort", "reasoning"],
        tab: None,
    },
    Described {
        id: "agents",
        title: "Agents",
        group: "Agents & Tools",
        icon: "bot",
        line: "Your subagents: their models, instructions and what they may do.",
        keywords: &["agents", "subagents", "instructions", "prompt", "model", "permissions", "rules", "claude code", "import"],
        tab: None,
    },
    Described {
        id: "vault",
        title: "Vault",
        group: "Agents & Tools",
        icon: "shield",
        line: "Sign-ins, keys, files and notes agents use without ever seeing them.",
        keywords: &["vault", "secrets", "passwords", "sign-ins", "api keys", "files", "notes", "waiting for you", "who can use it", "pause", "activity"],
        tab: Some("vault"),
    },
    Described {
        id: "mcp",
        title: "MCP Servers",
        group: "Agents & Tools",
        icon: "sliders",
        line: "Programs and web services that give agents more tools.",
        keywords: &["mcp", "servers", "tools", "add server", "sign in", "oauth", "command", "url"],
        tab: None,
    },
    Described {
        id: "skills",
        title: "Skills",
        group: "Agents & Tools",
        icon: "pencil",
        line: "Instructions and scripts agents load when a task calls for them.",
        keywords: &["skills", "instructions", "scripts", "recently deleted", "catalog"],
        tab: None,
    },
    Described {
        id: "advanced",
        title: "Advanced",
        group: "System",
        icon: "sliders",
        line: "This computer's logs, and diagnostics to copy.",
        keywords: &["advanced", "logs", "diagnostics", "troubleshoot"],
        tab: Some("advanced"),
    },
    Described {
        id: "accounts",
        title: "Accounts",
        group: "Models",
        icon: "user",
        line: "Coding agents, plans and providers.",
        keywords: &["sign in", "account", "api key"],
        tab: Some("accounts"),
    },
    Described {
        id: "models",
        title: "Models",
        group: "Models",
        icon: "sparkle",
        line: "Models used by default, on every computer.",
        keywords: &["model", "default", "title"],
        tab: None,
    },
    Described {
        id: "usage",
        title: "Usage",
        group: "Models",
        icon: "clock",
        line: "Notices and caps for usage limits.",
        keywords: &["limits", "notices", "caps"],
        tab: Some("accounts"),
    },
    Described {
        id: "every-account",
        title: "Accounts",
        group: "Models",
        icon: "key",
        line: "What your coding agents are signed in with, on all your computers.",
        keywords: &["sign in", "sign out", "account", "plan", "subscription", "provider", "api key", "coding agent", "add account"],
        tab: None,
    },
    Described {
        id: "updates",
        title: "Updates",
        group: "General",
        icon: "download",
        line: "Which Kuvo your computers have, and how new versions of Kuvo and your coding agents are installed.",
        keywords: &["version", "beta", "release", "check for updates", "automatic updates", "coding agent", "early versions"],
        tab: None,
    },
    Described {
        id: "away",
        title: "Computers That Are Away",
        group: "System",
        icon: "computer",
        line: "What your other computers keep for themselves, to change while they're away.",
        keywords: &[],
        tab: None,
    },
];

/// The sections `kuvo/settings` lists.
pub fn listed() -> impl Iterator<Item = &'static Described> {
    SECTIONS.iter().filter(|section| !matches!(section.id, "skills" | "mcp" | "away"))
}

/// The section by its id.
pub fn described(id: &str) -> Option<&'static Described> {
    SECTIONS.iter().find(|section| section.id == id)
}

impl Described {
    /// As `kuvo/settings` lists it, titled `title` (This Computer's, for who asks).
    pub fn listed(&self, title: &str) -> serde_json::Value {
        let mut section = serde_json::json!({ "id": self.id, "title": title, "group": self.group, "icon": self.icon, "line": self.line, "keywords": self.keywords });
        if let Some(tab) = self.tab {
            section["tab"] = serde_json::json!(tab);
        }
        section
    }
}
