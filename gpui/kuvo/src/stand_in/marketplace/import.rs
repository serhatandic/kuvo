//! Sample replies for importing skills from the other coding agents on this computer.
//! No agent folder is read.

pub(crate) struct Source {
    pub service: &'static str,
    pub title: &'static str,
    pub skills: &'static [Skill],
}

pub(crate) struct Skill {
    pub name: &'static str,
    pub synced: bool,
    pub alternative: Option<&'static str>,
    pub state: Option<&'static str>,
}

const fn skill(name: &'static str) -> Skill {
    Skill { name, synced: false, alternative: None, state: None }
}

const fn synced(name: &'static str) -> Skill {
    Skill { synced: true, ..skill(name) }
}

const fn blocked(name: &'static str, state: &'static str) -> Skill {
    Skill { state: Some(state), ..skill(name) }
}

pub(crate) const SOURCES: &[Source] = &[
    Source {
        service: "claude",
        title: "Claude Code",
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
        skills: &[skill("component-tests"), blocked("linked-notes", "linked"), skill("tailwind-migration")],
    },
    Source { service: "grok", title: "Grok", skills: &[] },
    Source { service: "antigravity", title: "Antigravity", skills: &[skill("android-build")] },
    Source { service: "opencode", title: "OpenCode", skills: &[skill("logs"), skill("triage-issue")] },
];
