//! A conversation's own choice travels with its saved instructions.

pub const KEY: &str = "kuvo.work-queue";
pub const DISABLED: &str = "Do not use the Work Queue.";
pub const INSTRUCTIONS: &str = "The user has asked this conversation not to use the Work Queue. Use it only when the user asks you to again; call queue_use with enabled: true if asked to resume.";

/// Recognize direct instructions (not quoted examples or arbitrary mentions).
/// More elaborate natural-language instructions are interpreted by the agent,
/// which can record the same choice with queue_use.
pub fn choice(text: &str) -> Option<bool> {
    let mut fence = None;
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            if let Some(marker) = ["```", "~~~"].into_iter().find(|marker| trimmed.starts_with(*marker)) {
                if fence == Some(marker) {
                    fence = None;
                } else if fence.is_none() {
                    fence = Some(marker);
                }
                return None;
            }
            if fence.is_some() || line.starts_with("    ") || line.starts_with('\t') {
                return None;
            }
            let line = line.trim().replace('’', "'").to_lowercase();
            let line = line.strip_prefix("please ").unwrap_or(&line);
            // An imperative followed by the task on the same line.
            let line = line.split_once(". ").map_or(line, |(first, _)| first);
            let line = line.trim_end_matches(['.', '!', ' ']);
            let line = [
                " for this session", " for this conversation", " for this bot",
                " in this session", " in this conversation", " in this bot",
                " for this task",
            ].iter().find_map(|suffix| line.strip_suffix(*suffix)).unwrap_or(line);
            match line {
                "do not use the work queue" | "don't use the work queue"
                | "do not use work queue" | "don't use work queue"
                | "stop using the work queue" | "stop using work queue"
                | "never use the work queue" | "never use work queue" => Some(false),
                "use the work queue again" | "use work queue again" => Some(true),
                _ => None,
            }
        })
        .last()
}
