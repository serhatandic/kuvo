//! Sample replies for importing skills from the other coding agents on this computer.
//! No agent folder is read.

pub(crate) struct Source {
    pub service: &'static str,
    pub title: &'static str,
    pub skills: &'static [Skill],
    pub blocked: &'static [Blocked],
}

pub(crate) struct Skill {
    pub name: &'static str,
    pub synced: bool,
    pub alternative: Option<&'static str>,
}

pub(crate) struct Blocked {
    pub name: &'static str,
    pub state: &'static str,
}

const fn skill(name: &'static str) -> Skill {
    Skill { name, synced: false, alternative: None }
}

const fn synced(name: &'static str) -> Skill {
    Skill { synced: true, ..skill(name) }
}

pub(crate) const SOURCES: &[Source] = &[
    Source {
        service: "claude",
        title: "Claude Code",
        blocked: &[],
        skills: &[
            skill("accessibility-audit"),
            synced("brand-guidelines"),
            synced("docx"),
            Skill { alternative: Some("frontend-design-claude"), ..synced("frontend-design") },
            skill("github-actions"),
            skill("incident-report"),
            skill("ios-simulator"),
            skill("localize-app-store-release-notes"),
            synced("mcp-builder"),
            synced("pdf"),
            synced("pptx"),
            skill("prepare-demo"),
            skill("review-rust"),
            synced("skill-creator"),
            synced("slack-gif-creator"),
            skill("swiftui-layout"),
            synced("theme-factory"),
            synced("web-artifacts-builder"),
            synced("webapp-testing"),
            synced("xlsx"),
        ],
    },
    Source {
        service: "codex",
        title: "Codex",
        blocked: &[],
        skills: &[
            skill("figma-implement-design"),
            skill("fix-github-actions"),
            skill("playwright"),
            Skill { alternative: Some("release-codex"), ..skill("release") },
        ],
    },
    Source {
        service: "cursor",
        title: "Cursor",
        skills: &[skill("component-tests"), skill("tailwind-migration")],
        blocked: &[Blocked { name: "linked-notes", state: "linked" }],
    },
    Source { service: "grok", title: "Grok", skills: &[], blocked: &[] },
    Source { service: "antigravity", title: "Antigravity", skills: &[skill("android-build")], blocked: &[] },
    Source { service: "opencode", title: "OpenCode", skills: &[skill("logs"), skill("triage-issue")], blocked: &[] },
];
