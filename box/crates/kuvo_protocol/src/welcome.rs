//! First-run presentation of the accounts catalog. Keep the catalog's actual sign-in
//! target even when the plan has a different name from the program that runs it.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Placement {
    First(u8),
    More(u8),
    Keys,
}

pub struct Row<'a> {
    pub name: &'a str,
    pub placement: Placement,
    /// Look up this program's Install action, if offered, before opening the account.
    pub program: &'a str,
}

pub fn row<'a>(agent: bool, id: &'a str, name: &'a str, plan: bool) -> Option<Row<'a>> {
    use Placement::*;
    let (name, placement) = match (agent, id) {
        (true, "claude-code") => ("Claude", First(0)),
        (true, "codex-cli") => ("ChatGPT", First(1)),
        (true, "cursor") => ("Grok Build", First(2)),
        (false, "github-copilot") => ("GitHub Copilot", First(3)),
        (false, "gitlab") => ("GitLab Duo", More(0)),
        (false, "opencode-go") => ("OpenCode Go", More(1)),
        (false, "opencode") => ("OpenCode Zen", More(2)),
        (false, "poe") => ("Poe", More(3)),
        (false, "xai") if plan => ("SuperGrok", More(4)),
        (true, "antigravity") => ("Antigravity", More(5)),
        (true, "opencode-agent") | (false, "github-work-queue" | "claude-agent") => return None,
        // Older catalogs can still list a second OAuth route for a native plan.
        (false, "openai" | "anthropic") if plan => return None,
        _ if plan => (name, More(6)),
        _ => (name, Keys),
    };
    Some(Row { name, placement, program: if agent { id } else { "opencode-agent" } })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_keeps_native_plans_and_provider_keys_distinct() {
        let chat = row(true, "codex-cli", "Codex", true).unwrap();
        assert_eq!((chat.name, chat.program, chat.placement), ("ChatGPT", "codex-cli", Placement::First(1)));
        for id in ["openai", "xai", "anthropic"] {
            assert_eq!(row(false, id, id, true).map(|row| row.name), (id == "xai").then_some("SuperGrok"));
            assert_eq!(row(false, id, id, false).unwrap().placement, Placement::Keys);
        }
        assert!(row(true, "opencode-agent", "OpenCode", false).is_none());
        for (id, name, plan) in [("github-copilot", "GitHub Copilot", true), ("gitlab", "GitLab Duo", true), ("opencode-go", "OpenCode Go", false), ("opencode", "OpenCode Zen", true), ("poe", "Poe", true)] {
            let account = row(false, id, id, plan).unwrap();
            assert_eq!((account.name, account.program), (name, "opencode-agent"));
            assert_ne!(account.placement, Placement::Keys);
        }
    }
}
