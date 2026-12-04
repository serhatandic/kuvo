//! Intentional additions to the frozen TypeScript route export.
//! None names a whole Rust-only route; Some names an added status on a shared route.

pub(super) const ADDITIONS: &[(&str, Option<u16>)] = &[
    ("GET kuvo/bot-import/sources", None),
    ("POST kuvo/bot-import/preview", None),
    ("POST kuvo/bot-import/apply", None),
    ("GET kuvo/file/preview", None),
    ("GET kuvo/marketplace/apps/:id/connections", None),
    ("GET kuvo/marketplace/skill-editor", None),
    ("POST kuvo/marketplace/skill-editor", None),
    ("GET kuvo/marketplace/skill-name", None),
    ("GET kuvo/marketplace/apps/:id/duplicates", None),
    ("POST kuvo/marketplace/apps/:id/sign-in-all", None),
    ("POST kuvo/marketplace/apps/:id/sign-in", None),
    ("POST kuvo/marketplace/apps/:id/sign-in-again", None),
    ("POST kuvo/marketplace/apps/:id/sign-out", None),
    ("POST kuvo/marketplace/apps/:id/try-again", None),
    ("POST kuvo/marketplace/apps/:id/rename", None),
    ("POST kuvo/marketplace/apps/:id/remove", None),
    ("POST kuvo/marketplace/reminders/later", None),
    ("POST kuvo/marketplace/apps/custom", Some(409)),
    ("POST kuvo/marketplace/apps/:id/add", Some(409)),
    ("POST kuvo/marketplace/skills/add-to-kuvo", None),
    ("GET kuvo/projects/remove", None),
    ("GET kuvo/work-queue/preferences", None),
    ("PATCH kuvo/work-queue/preferences", None),
    ("POST kuvo/agent-tools", Some(503)),
    ("POST kuvo/setup/notices/seen", None),
    ("POST kuvo/setup/notices/dismiss", None),
    ("POST kuvo/setup/notices/clear", None),
    ("POST kuvo/agents/api/session/:id/edit-resend", None),
    ("POST kuvo/vault/ssh-key/check", None),
    ("POST kuvo/account/rentals/:id/export", None),
    ("POST kuvo/sessions/:id/stop", Some(504)),
    ("POST kuvo/sessions/:id/queue/hold", Some(504)),
    ("GET kuvo/sessions/:id/queue/:item/edit", Some(504)),
    ("POST kuvo/sessions/:id/queue/:item/edit", Some(504)),
    ("DELETE kuvo/sessions/:id/queue/:item", Some(504)),
];

// Request bodies added to a shared route that didn't declare one in the frozen export.
pub(super) const BODY_ADDITIONS: &[&str] = &["POST kuvo/box/rehome"];
