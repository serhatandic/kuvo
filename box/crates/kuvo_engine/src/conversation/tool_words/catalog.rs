//! Tool and integration words used by the existing message protocol.

use serde_json::Value;

use crate::conversation::activity::Phase;

// A more specific description can use structured facts supplied by the agent,
// rather than interpreting its arguments. The ordinary name catalogue is the fallback.
struct Variant {
    name: &'static str,
    field: &'static str,
    values: &'static [&'static str],
    said: &'static str,
    doing: &'static str,
}

const VARIANTS: &[Variant] = &[Variant {
    name: "taskstop",
    field: "task_type",
    values: &["local_agent", "remote_agent"],
    said: "Stopped a subagent",
    doing: "Stopping a subagent",
}];

pub(super) fn bridge_words(name: &str, metadata: &Value) -> Option<(&'static str, &'static str)> {
    if let Some(rule) = VARIANTS.iter().find(|rule| {
        rule.name.eq_ignore_ascii_case(name)
            && metadata[rule.field].as_str().is_some_and(|value| rule.values.contains(&value))
    }) {
        return Some((rule.said, rule.doing));
    }
    BRIDGE.iter().find_map(|&(id, said, doing)| {
        id.eq_ignore_ascii_case(name).then_some((said, doing))
    })
}

pub(super) const BUILT_IN: &[&str] = &[
    "bash",
    "shell",
    "read",
    "edit",
    "multiedit",
    "patch",
    "apply_patch",
    "write",
    "grep",
    "glob",
    "list",
    "ls",
    "webfetch",
    "websearch",
    "task",
    "subagent",
    "todowrite",
    "todoread",
    "question",
    "skill",
    "codesearch",
    "lsp",
    "invalid",
    "batch",
    "plan_enter",
    "plan_exit",
    "execute",
    "context",
];

pub(super) fn did_once(name: &str) -> &'static str {
    match name {
        "shell" | "bash" => "Ran 1 command",
        "execute" => "Ran code",
        "read" => "Read 1 file",
        "edit" | "multiedit" | "patch" | "apply_patch" | "write" => "Edited 1 file",
        "grep" | "glob" | "list" | "ls" | "websearch" | "codesearch" => "Searched once",
        "webfetch" => "Read 1 web page",
        "task" | "subagent" => "Asked 1 subagent",
        "todowrite" | "todoread" => "Updated its plan",
        _ => "Used 1 tool",
    }
}

/// The word for not having done what a step's title starts with ("Ran": didn’t "run").
pub(super) fn did_not(first: &str) -> Option<&'static str> {
    Some(match first {
        "Added" => "add",
        "Answered" => "answer",
        "Asked" => "ask",
        "Attached" => "attach",
        "Canceled" => "cancel",
        "Checked" => "check",
        "Chose" => "choose",
        "Clicked" => "click",
        "Closed" => "close",
        "Created" => "create",
        "Drafted" => "draft",
        "Ended" => "end",
        "Entered" => "enter",
        "Filled" => "fill",
        "Gave" => "give",
        "Handed" => "hand",
        "Hovered" => "hover",
        "Imported" => "import",
        "Interrupted" => "interrupt",
        "Left" => "leave",
        "Listed" => "list",
        "Looked" => "look",
        "Made" => "make",
        "Managed" => "manage",
        "Marked" => "mark",
        "Opened" => "open",
        "Pressed" => "press",
        "Proposed" => "propose",
        "Published" => "publish",
        "Ran" => "run",
        "Read" => "read",
        "Recalled" => "recall",
        "Recorded" => "record",
        "Removed" => "remove",
        "Reported" => "report",
        "Resumed" => "resume",
        "Saved" => "save",
        "Scheduled" => "schedule",
        "Scrolled" => "scroll",
        "Searched" => "search",
        "Sent" => "send",
        "Set" => "set",
        "Shared" => "share",
        "Showed" => "show",
        "Signed" => "sign",
        "Started" => "start",
        "Stopped" => "stop",
        "Subscribed" => "subscribe",
        "Suggested" => "suggest",
        "Summarized" => "summarize",
        "Switched" => "switch",
        "Took" => "take",
        "Thought" => "think",
        "Typed" => "type",
        "Unsubscribed" => "unsubscribe",
        "Updated" => "update",
        "Used" => "use",
        "Viewed" => "view",
        "Waited" => "wait",
        "Watched" => "watch",
        "Went" => "go",
        "Worked" => "work",
        "Wrote" => "write",
        _ => return None,
    })
}

pub(super) const BRIDGE: &[(&str, &str, &str)] = &[
    (
        "artifact",
        "Published an artifact",
        "Publishing an artifact",
    ),
    (
        "endconversation",
        "Ended the conversation",
        "Ending the conversation",
    ),
    (
        "listmcpresourcestool",
        "Listed available resources",
        "Listing available resources",
    ),
    ("listplugins", "Listed plugins", "Listing plugins"),
    ("listskills", "Listed skills", "Listing skills"),
    (
        "powershell",
        "Ran a PowerShell command",
        "Running a PowerShell command",
    ),
    ("propose_skills", "Proposed skills", "Proposing skills"),
    (
        "readmcpresourcetool",
        "Read a resource",
        "Reading a resource",
    ),
    ("repl", "Ran code", "Running code"),
    ("searchplugins", "Searched plugins", "Searching plugins"),
    ("searchskills", "Searched skills", "Searching skills"),
    ("sendfeedback", "Drafted feedback", "Drafting feedback"),
    ("senduserfile", "Sent you a file", "Sending you a file"),
    (
        "shareonboardingguide",
        "Shared the onboarding guide",
        "Sharing the onboarding guide",
    ),
    (
        "subagenthandback",
        "Handed back its report",
        "Handing back its report",
    ),
    (
        "suggestplugininstall",
        "Suggested plugins",
        "Suggesting plugins",
    ),
    ("suggestskills", "Suggested skills", "Suggesting skills"),
    (
        "waitformcpservers",
        "Waited for tools to connect",
        "Waiting for tools to connect",
    ),
    (
        "followup_task",
        "Gave a subagent another task",
        "Giving a subagent another task",
    ),
    ("create_channel", "Created a channel", "Creating a channel"),
    ("get_channels", "Listed channels", "Listing channels"),
    ("list_threads", "Listed threads", "Listing threads"),
    ("search_posts", "Searched posts", "Searching posts"),
    ("read_thread", "Read a thread", "Reading a thread"),
    ("read_post", "Read a post", "Reading a post"),
    (
        "subscribe",
        "Subscribed to a thread",
        "Subscribing to a thread",
    ),
    (
        "unsubscribe",
        "Unsubscribed from a thread",
        "Unsubscribing from a thread",
    ),
    ("post", "Published a post", "Publishing a post"),
    ("exec", "Ran code", "Running code"),
    ("functions.wait", "Waited for code to finish", "Waiting for code to finish"),
    (
        "request_user_input_async",
        "Asked a question",
        "Asking a question",
    ),
    (
        "send_message_to_user_async",
        "Sent a message",
        "Sending a message",
    ),
    (
        "spawn_agents_on_csv",
        "Started subagents",
        "Starting subagents",
    ),
    (
        "report_agent_job_result",
        "Reported a task result",
        "Reporting a task result",
    ),
    ("open_in_codex", "Opened it in Codex", "Opening it in Codex"),
    (
        "wait_shell",
        "Waited for a command",
        "Waiting for a command",
    ),
    (
        "kill_shell",
        "Stopped a background command",
        "Stopping a background command",
    ),
    (
        "taskstop",
        "Stopped a background command",
        "Stopping a background command",
    ),
    (
        "taskoutput",
        "Read a background task's output",
        "Reading a background task's output",
    ),
    (
        "monitor",
        "Watched a background command",
        "Watching a background command",
    ),
    ("toolsearch", "Looked up tools", "Looking up tools"),
    ("workflow", "Ran a workflow", "Running a workflow"),
    ("sendmessage", "Sent a message", "Sending a message"),
    ("listagents", "Listed the agents", "Listing the agents"),
    (
        "schedulewakeup",
        "Scheduled a wake-up",
        "Scheduling a wake-up",
    ),
    ("reportfindings", "Reported findings", "Reporting findings"),
    ("enterworktree", "Entered a worktree", "Entering a worktree"),
    ("exitworktree", "Left a worktree", "Leaving a worktree"),
    (
        "enterplanmode",
        "Started planning",
        "Starting to plan",
    ),
    (
        "croncreate",
        "Scheduled a recurring task",
        "Scheduling a recurring task",
    ),
    (
        "crondelete",
        "Canceled a recurring task",
        "Canceling a recurring task",
    ),
    (
        "cronlist",
        "Listed recurring tasks",
        "Listing recurring tasks",
    ),
    (
        "remotetrigger",
        "Managed a scheduled cloud task",
        "Managing a scheduled cloud task",
    ),
    (
        "pushnotification",
        "Sent you a notification",
        "Sending you a notification",
    ),
    ("taskcreate", "Created a task", "Creating a task"),
    ("taskupdate", "Updated a task", "Updating a task"),
    ("taskget", "Read a task", "Reading a task"),
    ("tasklist", "Listed tasks", "Listing tasks"),
    ("teamcreate", "Created a team", "Creating a team"),
    ("teamdelete", "Removed a team", "Removing a team"),
    (
        "agent_sendInput",
        "Wrote to a subagent",
        "Writing to a subagent",
    ),
    (
        "agent_resumeAgent",
        "Resumed a subagent",
        "Resuming a subagent",
    ),
    (
        "agent_closeAgent",
        "Closed a subagent",
        "Closing a subagent",
    ),
    (
        "agent_action",
        "Worked with a subagent",
        "Working with a subagent",
    ),
    ("wait", "Waited for subagents", "Waiting for subagents"),
    ("update_plan", "Updated its plan", "Updating its plan"),
    (
        "request_user_input",
        "Asked a question",
        "Asking a question",
    ),
    ("shell_command", "Ran a command", "Running a command"),
    ("exec_command", "Ran a command", "Running a command"),
    (
        "write_stdin",
        "Sent input to a command",
        "Sending input to a command",
    ),
    ("spawn_agent", "Started a subagent", "Starting a subagent"),
    ("send_input", "Wrote to a subagent", "Writing to a subagent"),
    ("resume_agent", "Resumed a subagent", "Resuming a subagent"),
    ("close_agent", "Closed a subagent", "Closing a subagent"),
    (
        "wait_agent",
        "Waited for subagents",
        "Waiting for subagents",
    ),
    (
        "list_mcp_resources",
        "Listed available resources",
        "Listing available resources",
    ),
    (
        "list_mcp_resource_templates",
        "Listed resource templates",
        "Listing resource templates",
    ),
    ("read_mcp_resource", "Read a resource", "Reading a resource"),
    ("view_image", "Viewed an image", "Viewing an image"),
    ("read_file", "Read a file", "Reading a file"),
    ("list_dir", "Listed a folder", "Listing a folder"),
    ("grep_files", "Searched files", "Searching files"),
    ("search_query", "Searched the web", "Searching the web"),
    (
        "agent_interruptAgent",
        "Interrupted a subagent",
        "Interrupting a subagent",
    ),
    (
        "interrupt_agent",
        "Interrupted a subagent",
        "Interrupting a subagent",
    ),
    (
        "multi_tool_use.parallel",
        "Used several tools at once",
        "Using several tools at once",
    ),
    ("image_gen", "Made an image", "Making an image"),
    ("file_search", "Searched files", "Searching files"),
    ("web_search", "Searched the web", "Searching the web"),
    ("open_image", "Viewed an image", "Viewing an image"),
    ("get_goal", "Read its goal", "Reading its goal"),
    ("create_goal", "Set a goal", "Setting a goal"),
    ("update_goal", "Updated its goal", "Updating its goal"),
    ("plan", "Proposed a plan", "Proposing a plan"),
    ("memory", "Recalled from memory", "Recalling from memory"),
    ("hook", "Ran a hook", "Running a hook"),
    ("sleep", "Waited", "Waiting"),
    ("think", "Thought it over", "Thinking it over"),
    ("generate_image", "Made an image", "Making an image"),
    (
        "record_screen",
        "Recorded the screen",
        "Recording the screen",
    ),
    ("lints", "Checked for problems", "Checking for problems"),
    ("tool_search", "Looked up tools", "Looking up tools"),
    ("tool", "Used a tool", "Using a tool"),
];

pub(super) const OWN: &[(&str, &str, &str)] = &[
    ("find_tools", "Looked up Kuvo's tools", "Looking up Kuvo's tools"),
    // (Only until its input names the tool it runs, as which it's then worded.)
    ("call_tool", "Used Kuvo's tools", "Using Kuvo's tools"),
    ("browser_navigate", "Opened a page", "Opening a page"),
    ("browser_snapshot", "Read the page", "Reading the page"),
    (
        "browser_click",
        "Clicked on the page",
        "Clicking on the page",
    ),
    ("browser_type", "Typed on the page", "Typing on the page"),
    ("browser_select", "Chose an option", "Choosing an option"),
    ("browser_scroll", "Scrolled the page", "Scrolling the page"),
    ("browser_press", "Pressed a key", "Pressing a key"),
    ("browser_back", "Went back a page", "Going back a page"),
    (
        "browser_forward",
        "Went forward a page",
        "Going forward a page",
    ),
    (
        "browser_text",
        "Read the page's text",
        "Reading the page's text",
    ),
    (
        "browser_screenshot",
        "Took a screenshot",
        "Taking a screenshot",
    ),
    (
        "browser_save_pdf",
        "Saved the page as a PDF",
        "Saving the page as a PDF",
    ),
    (
        "browser_wait",
        "Waited for the page",
        "Waiting for the page",
    ),
    (
        "browser_hover",
        "Hovered over the page",
        "Hovering over the page",
    ),
    ("browser_new_tab", "Opened a tab", "Opening a tab"),
    ("browser_upload", "Attached files", "Attaching files"),
    ("browser_tabs", "Managed the tabs", "Managing the tabs"),
    ("browser_sign_in", "Signed in", "Signing in"),
    (
        "browser_fill",
        "Filled a field from the vault",
        "Filling a field from the vault",
    ),
    ("browser_ask_code", "Asked for a code", "Asking for a code"),
    (
        "browser_ask_user",
        "Asked for help on the page",
        "Asking for help on the page",
    ),
    (
        "show_in_panel",
        "Showed it in the panel",
        "Showing it in the panel",
    ),
    ("show_file", "Showed a file", "Showing a file"),
    ("mark_final", "Marked a file final", "Marking a file final"),
    ("show_widget", "Showed a widget", "Showing a widget"),
    ("list_agents", "Listed the agents", "Listing the agents"),
    (
        "read_conversation",
        "Read a conversation",
        "Reading a conversation",
    ),
    ("send_message", "Sent a message", "Sending a message"),
    (
        "run_in_background",
        "Started a background command",
        "Starting a background command",
    ),
    (
        "schedule_wake_up",
        "Scheduled a wake-up",
        "Scheduling a wake-up",
    ),
    ("watch_for_change", "Set up a watch", "Setting up a watch"),
    (
        "list_wake_ups",
        "Listed the wake-ups",
        "Listing the wake-ups",
    ),
    (
        "cancel_wake_up",
        "Canceled a wake-up",
        "Canceling a wake-up",
    ),
    ("set_job", "Updated its job", "Updating its job"),
    ("start_session", "Started a session", "Starting a session"),
    (
        "list_sessions",
        "Listed its sessions",
        "Listing its sessions",
    ),
    ("stop_session", "Stopped a session", "Stopping a session"),
    ("stop_command", "Stopped a command", "Stopping a command"),
    (
        "compact_session",
        "Summarized a session",
        "Summarizing a session",
    ),
    ("switch_model", "Switched a session’s model", "Switching a session’s model"),
    ("resume_session", "Resumed a session", "Resuming a session"),
    ("answer_ask", "Answered a session", "Answering a session"),
    (
        "settings_read",
        "Read Kuvo's settings",
        "Reading Kuvo's settings",
    ),
    (
        "settings_change",
        "Asked for a change in Settings",
        "Asking for a change in Settings",
    ),
    ("list_models", "Listed the models", "Listing the models"),
    ("make_project", "Made a project", "Making a project"),
    ("skill_read", "Read the skills", "Reading the skills"),
    ("skill_propose", "Proposed a skill", "Proposing a skill"),
    ("bot_read", "Read the bots", "Reading the bots"),
    ("bot_propose", "Proposed a bot", "Proposing a bot"),
    ("bot_change", "Changed a bot", "Changing a bot"),
    ("bot_delete", "Asked to delete a bot", "Asking to delete a bot"),
    (
        "list_projects",
        "Listed the projects",
        "Listing the projects",
    ),
    (
        "plan_limits",
        "Checked the plan's limits",
        "Checking the plan's limits",
    ),
    (
        "use_limit_reset",
        "Used a limit reset",
        "Using a limit reset",
    ),
    (
        "notify_user",
        "Sent you a notification",
        "Sending you a notification",
    ),
    (
        "queue_list",
        "Listed the Work Queue",
        "Listing the Work Queue",
    ),
    (
        "queue_show",
        "Read a Work Queue item",
        "Reading a Work Queue item",
    ),
    (
        "queue_add",
        "Added to the Work Queue",
        "Adding to the Work Queue",
    ),
    (
        "queue_update",
        "Updated a Work Queue item",
        "Updating a Work Queue item",
    ),
    (
        "queue_hand",
        "Handed off a Work Queue item",
        "Handing off a Work Queue item",
    ),
    (
        "queue_remove",
        "Removed a Work Queue item",
        "Removing a Work Queue item",
    ),
    (
        "queue_labels",
        "Managed the Work Queue's labels",
        "Managing the Work Queue's labels",
    ),
    (
        "queue_import",
        "Imported items into the Work Queue",
        "Importing items into the Work Queue",
    ),
    (
        "vault_items",
        "Listed the vault's items",
        "Listing the vault's items",
    ),
    (
        "vault_ask",
        "Asked for a vault item",
        "Asking for a vault item",
    ),
    (
        "vault_run",
        "Ran a command with vault values",
        "Running a command with vault values",
    ),
    (
        "sandbox_ask",
        "Asked to run a command",
        "Asking to run a command",
    ),
];

pub(super) struct Target {
    pub(super) field: &'static str,
    pub(super) said: &'static str,
    pub(super) doing: &'static str,
    pub(super) quoted: bool,
}

pub(super) fn target(name: &str) -> Option<Target> {
    let (field, said, doing, quoted) = match name {
        "read_conversation" => (
            "of",
            "Read {}’s conversation",
            "Reading {}’s conversation",
            false,
        ),
        "send_message" => (
            "to",
            "Sent a message to {}",
            "Sending a message to {}",
            false,
        ),
        "make_project" => (
            "name",
            "Made the project {}",
            "Making the project {}",
            false,
        ),
        "skill_read" => (
            "name",
            "Read the skill {}",
            "Reading the skill {}",
            false,
        ),
        "queue_add" => (
            "title",
            "Added {} to the Work Queue",
            "Adding {} to the Work Queue",
            true,
        ),
        // (A lookup, worded as the agents' own tool searches are.)
        "find_tools" => (
            "query",
            "Looked up Kuvo's tools · {}",
            "Looking up Kuvo's tools · {}",
            false,
        ),
        _ => return None,
    };
    Some(Target {
        field,
        said,
        doing,
        quoted,
    })
}

pub(super) const MCP: &[(&str, &str)] = &[
    ("linear", "Linear"),
    ("sentry", "Sentry"),
    ("notion", "Notion"),
    ("atlassian", "Jira and Confluence"),
    ("stripe", "Stripe"),
    ("supabase", "Supabase"),
    ("neon", "Neon"),
    ("context7", "Context7"),
    ("cloudflare-docs", "Cloudflare Docs"),
    ("huggingface", "Hugging Face"),
    ("chrome-devtools", "Chrome DevTools"),
    ("apple-calendar", "Apple Calendar and Reminders"),
    ("microsoft-365", "Outlook and Microsoft 365"),
    ("fastmail", "Fastmail"),
    ("caldav", "Other Calendars"),
    ("gmail", "Gmail"),
    ("google-calendar", "Google Calendar"),
    ("slack", "Slack"),
    ("github", "GitHub"),
    ("gitlab", "GitLab"),
    ("todoist", "Todoist"),
    ("calendly", "Calendly"),
    ("figma", "Figma"),
    ("asana", "Asana"),
    ("zoom", "Zoom"),
];

/// What an agent does as it runs a tool (its bare name, in lower case), as the line under its
/// conversation says it. Only a tool known here says more than that one is used: a command that
/// reads a file is a command.
pub(super) fn phase(name: &str) -> Phase {
    match name {
        "read" | "webfetch" | "read_file" | "view_image" | "open_image" | "listmcpresourcestool"
        | "readmcpresourcetool" | "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource"
        | "read_conversation" | "group_chat_read" | "queue_show" | "queue_read" | "read_thread" | "read_post"
        | "browser_snapshot" | "browser_text" | "browser_screenshot" => Phase::Reading,
        "grep" | "glob" | "list" | "ls" | "websearch" | "codesearch" | "lsp" | "lints" | "list_dir"
        | "grep_files" | "search_query" | "file_search" | "web_search" | "search_posts" | "toolsearch"
        | "tool_search" | "find_tools" => Phase::Searching,
        "edit" | "multiedit" | "patch" | "apply_patch" | "write" => Phase::Editing,
        "shell" | "bash" | "powershell" | "execute" | "exec" | "repl" | "shell_command" | "exec_command" => Phase::Running,
        // (Its call lasts for as long as the subagent works, where the turn waits for it.)
        "task" | "subagent" | "spawn_agent" | "spawn_agents_on_csv" | "wait_agent" | "agent_wait" => Phase::Subagent,
        "followup_task" | "send_input" | "resume_agent" | "agent_sendinput" | "agent_resumeagent" => Phase::Asking,
        "wait_shell" | "functions.wait" | "taskoutput" | "monitor" => Phase::Command,
        "send_message" | "sendmessage" | "send_message_to_user_async" | "start_session" | "answer_ask"
        | "notify_user" | "pushnotification" | "group_chat_say" | "post" => Phase::Sending,
        "group_pass" | "group_hand_out" | "group_chat_pass" | "group_chat_floor" => Phase::Passing,
        // (Both wait for you.)
        "browser_ask_code" | "browser_ask_user" => Phase::You,
        _ => Phase::Using,
    }
}
