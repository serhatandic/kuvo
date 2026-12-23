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

/// The line a skill's SKILL.md gives it.
pub(crate) fn description(name: &str) -> &'static str {
    match name {
        "accessibility-audit" => "Check a page for keyboard, contrast and screen reader problems.",
        "brand-guidelines" => "Apply the brand’s colours, type and tone.",
        "docx" => "Read and write Word documents.",
        "frontend-design" => "Distinctive, production-grade front ends that don’t look templated.",
        "github-actions" | "fix-github-actions" => "Find why a workflow fails, and fix it.",
        "incident-report" => "Write up what broke, for whom, and what stops it from happening again.",
        "localize-app-store-release-notes" => "Release notes in every language the app is sold in.",
        "pdf" => "Read, fill and merge PDF files.",
        "playwright" => "Drive a browser to try a page the way a person would.",
        "release" => "Tag, build and publish a version.",
        "component-tests" => "Write tests for a component’s states before changing it.",
        "tailwind-migration" => "Move a stylesheet to utility classes, a component at a time.",
        "triage-issue" => "Reproduce an issue, label it and say what it needs.",
        _ => "",
    }
}
