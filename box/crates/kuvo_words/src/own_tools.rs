//! Kuvo's own tools as a box names their steps: `kuvo_show_file` (and `mcp__kuvo__show_file`),
//! COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
//! or, in conversations from before and from older boxes, by the old name `kuvo-browser`.

/// The tool a step's name is, if it's one of Kuvo's own.
pub fn tool(name: &str) -> Option<&str> {
    ["kuvo-browser", "kuvo"]
        .into_iter()
        .find_map(|server| {
            name.strip_prefix(server)
                .and_then(|rest| rest.strip_prefix('_'))
                .or_else(|| name.strip_prefix("mcp__")?.strip_prefix(server)?.strip_prefix("__"))
        })
        .filter(|tool| !tool.is_empty())
}

/// Whether a step's name is Kuvo's own `tool`.
pub fn is(name: &str, tool: &str) -> bool {
    self::tool(name) == Some(tool)
}

#[cfg(test)]
mod tests {
    #[test]
    fn steps_by_the_new_name_and_the_old_are_kuvos_own() {
        for name in ["kuvo_show_file", "mcp__kuvo__show_file", "kuvo-browser_show_file", "mcp__kuvo-browser__show_file"] {
            assert!(super::is(name, "show_file"), "{name}");
        }
        assert!(!super::is("other_show_file", "show_file"));
        assert_eq!(super::tool("kuvo_browser_screenshot"), Some("browser_screenshot"));
    }
}
