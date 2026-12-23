//! Display titles shared by the resident's usage, computers and work answers.

fn initial(id: &str) -> String {
    let mut letters = id.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

pub(crate) fn plan_title(id: &str) -> String {
    match id {
        "codex" => "ChatGPT",
        "grok" => "SuperGrok",
        "copilot" => "Copilot",
        "openrouter" => "OpenRouter",
        "zai" => "Z.ai",
        "ollama" => "Ollama",
        "opencode" => "OpenCode Go",
        _ => return initial(id),
    }
    .into()
}

pub(crate) fn spend_title(id: &str) -> String {
    match id {
        "claude" => "Claude",
        "codex" => "Codex",
        "cursor" => "Grok Build",
        "antigravity" => "Antigravity",
        "copilot" => "Copilot",
        "grok" => "Grok",
        "opencode" => "OpenCode",
        "openrouter" => "OpenRouter",
        "zai" => "Z.ai",
        "ollama" => "Ollama",
        _ => {
            // The reference capitalizes each ASCII word of an unrecognized service id.
            let mut boundary = true;
            return id
                .chars()
                .map(|c| {
                    let word = c.is_ascii_alphanumeric() || c == '_';
                    let shown = if word && boundary {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    };
                    boundary = !word;
                    shown
                })
                .collect();
        }
    }
    .into()
}

pub fn work_title(provider: &str, name: &str, label: Option<&str>) -> String {
    let title = match provider.split('@').next().unwrap_or_default() {
        "claude-code" => "Claude",
        "codex-cli" => "Codex",
        "grok-cli" => "Grok",
        "cursor" => "Grok Build",
        "antigravity" => "Antigravity",
        "github-copilot" => "Copilot",
        "openrouter" => "OpenRouter",
        "zai" | "zai-coding-plan" => "Z.ai",
        "opencode-go" => "OpenCode Go",
        _ => name,
    };
    match label.filter(|label| !label.is_empty() && *label != title) {
        Some(label) => format!("{title} · {label}"),
        None => title.into(),
    }
}
