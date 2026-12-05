//! The name Kuvo's own tools go by among an agent's MCP servers: `kuvo`, so its tools are
//! `kuvo_start_session` in the engine and `mcp__kuvo__start_session` in Claude Code. Steps
//! kept from before, and older boxes, name them `kuvo-browser`.

/// The server's name, as the box registers it in every agent.
pub const SERVER: &str = "kuvo";
/// The name before, read in past conversations' steps and from older boxes.
pub const OLD_SERVER: &str = "kuvo-browser";

/// Tools only a bot is offered: it keeps a job, comes back on its own, and looks after the
/// sessions and projects it makes. A plain session still starts sessions (and reads the models and
/// projects to start them with), answers them, and lists or cancels wake-ups it already has.
pub const BOT_ONLY: &[&str] = &[
    "set_job",
    "notify_user",
    "schedule_wake_up",
    "watch_for_change",
    "stop_session",
    "compact_session",
    "make_project",
];

/// The tool a step's name is, if it's one of Kuvo's own: `kuvo_send_message`,
/// `mcp__kuvo__send_message`, or either with the old name.
pub fn tool(name: &str) -> Option<&str> {
    let plain = |server: &str| name.strip_prefix(server)?.strip_prefix('_');
    let mcp = |server: &str| name.strip_prefix("mcp__")?.strip_prefix(server)?.strip_prefix("__");
    [OLD_SERVER, SERVER]
        .into_iter()
        .find_map(|server| plain(server).or_else(|| mcp(server)))
        .filter(|tool| !tool.is_empty())
}

/// The engine's name for one of Kuvo's own tools: `kuvo_{tool}`.
pub fn named(tool: &str) -> String {
    format!("{SERVER}_{tool}")
}

/// Whether `name` is Kuvo's own `tool`, by either name.
pub fn is(name: &str, tool: &str) -> bool {
    self::tool(name) == Some(tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_names_its_tool_by_the_new_name_or_the_old() {
        for name in ["kuvo_show_file", "mcp__kuvo__show_file", "kuvo-browser_show_file", "mcp__kuvo-browser__show_file"] {
            assert_eq!(tool(name), Some("show_file"), "{name}");
        }
        assert_eq!(tool("kuvo_browser_navigate"), Some("browser_navigate"));
        for name in ["kuvo_", "kuvoshow_file", "linear_list_issues", "mcp__linear__list", "show_file"] {
            assert_eq!(tool(name), None, "{name}");
        }
    }
}
