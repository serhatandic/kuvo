//! Drafts of the new Settings (#5111): one sidebar with three headings (you on this device, your
//! setup on all your computers, a computer by its picker) and the search on top, each page filled
//! with the rows it will have, drawn from stand-in values. Nothing here is read from or sent to a
//! box yet. Shown only when `KUVO_SETTINGS_DRAFT` is `lines` or `cards`; off, Settings is as it was.
//!
//! The two looks differ where the pick matters: how the headings and the computer picker read,
//! how dense a page is, and how a page says where its settings are kept.

use gpui::{AnyElement, App, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    button::{Button, ButtonSize},
    row::{NavRow, SectionHeader},
    small::Switch,
    theme::{radius, space},
};

use super::SettingsView;

/// Which draft is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Flat rows under quiet group labels, the picker as the third heading itself, where a page's
    /// settings are kept said in a line under its title.
    Lines,
    /// Rows in cards, the picker a box under the Computer heading, where a page's settings are
    /// kept said in a pill beside its title.
    Cards,
}

impl Look {
    /// The draft the environment asks for, if any.
    pub fn from_env() -> Option<Look> {
        match std::env::var("KUVO_SETTINGS_DRAFT").ok()?.as_str() {
            "lines" | "a" => Some(Look::Lines),
            "cards" | "b" => Some(Look::Cards),
            _ => None,
        }
    }
}

/// A draft shown: its look and the page open.
#[derive(Clone, Debug)]
pub struct Draft {
    pub look: Look,
    pub page: &'static str,
}

impl Draft {
    pub fn new(look: Look) -> Draft {
        Draft { look, page: "general" }
    }
}

/// Where a page's settings are kept.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Device,
    Setup,
    Computer,
}

struct Page {
    id: &'static str,
    title: &'static str,
    icon: IconName,
    scope: Scope,
    groups: &'static [Group],
}

struct Group {
    label: &'static str,
    words: &'static str,
    rows: &'static [Line],
}

struct Line {
    title: &'static str,
    detail: &'static str,
    control: Ctl,
    /// Other words a search finds it by.
    aliases: &'static str,
}

#[derive(Clone, Copy)]
enum Style {
    Plain,
    Danger,
}

#[derive(Clone, Copy)]
enum Ctl {
    Switch(bool),
    Menu(&'static str),
    Segments(&'static [&'static str], usize),
    Field(&'static str),
    Area(&'static str),
    Button(&'static str, Style),
    Text(&'static str),
    TextButton(&'static str, &'static str),
    Opens(&'static str),
    Keys(&'static str),
    Used(&'static [(&'static str, f32)]),
}

const fn line(title: &'static str, detail: &'static str, control: Ctl) -> Line {
    Line { title, detail, control, aliases: "" }
}

const fn found_by(title: &'static str, detail: &'static str, control: Ctl, aliases: &'static str) -> Line {
    Line { title, detail, control, aliases }
}

const fn group(label: &'static str, rows: &'static [Line]) -> Group {
    Group { label, words: "", rows }
}

const COMPUTER: &str = "This Mac";

const PAGES: &[Page] = &[
    Page { id: "general", title: "General", icon: IconName::Settings, scope: Scope::Device, groups: &[
        group("Writing", &[
            found_by("Send with", "The other one starts a new line.", Ctl::Segments(&["Return", "⌘Return"], 0), "enter send key keyboard"),
        ]),
        group("Opening", &[
            found_by("Open files in", "Code and text files the agents show you.", Ctl::Menu("Visual Studio Code"), "editor"),
            line("Side panel starts with", "What a session's panel shows first.", Ctl::Menu("Changes")),
        ]),
        group("Menu bar", &[
            found_by("Show Kuvo in the menu bar", "Sessions that need you, and New Session, from the menu bar.", Ctl::Switch(true), "tray status"),
        ]),
    ] },
    Page { id: "appearance", title: "Appearance", icon: IconName::Sun, scope: Scope::Device, groups: &[
        group("", &[
            found_by("Theme", "", Ctl::Segments(&["Light", "Dark", "System"], 2), "dark mode light mode"),
            found_by("Text size", "", Ctl::Segments(&["Small", "Default", "Larger"], 1), "font zoom"),
            found_by("Dotted background", "Faint dots behind conversations and pages.", Ctl::Switch(true), "dots pattern"),
            line("Agent's steps", "Every step an agent takes, or a summary of them.", Ctl::Segments(&["All", "Summary"], 0)),
        ]),
    ] },
    Page { id: "notifications", title: "Notifications", icon: IconName::Bell, scope: Scope::Device, groups: &[
        Group { label: "Tell me when", words: "", rows: &[
            found_by("A session finishes", "", Ctl::Menu("When Kuvo is in the background"), "done alert"),
            found_by("A session needs you", "A question or a permission to give.", Ctl::Menu("Always"), "ask question permission alert"),
            line("Bots and group chats", "A bot finishes, or someone writes in a group chat.", Ctl::Menu("When Kuvo is in the background")),
        ] },
        group("How", &[
            found_by("Play a sound", "", Ctl::Switch(true), "sound chime"),
            line("Count on the Dock icon", "Sessions that need you.", Ctl::Switch(true)),
            line("System settings", "Banners, alerts and Focus are macOS's.", Ctl::Button("Open System Settings…", Style::Plain)),
        ]),
    ] },
    Page { id: "keyboard", title: "Keyboard", icon: IconName::Grid, scope: Scope::Device, groups: &[
        group("Sessions", &[
            line("New session", "", Ctl::Keys("⌘N")),
            line("Search sessions", "", Ctl::Keys("⌘K")),
            line("Stop the agent", "", Ctl::Keys("⌘.")),
        ]),
        group("Window", &[
            line("Side panel", "", Ctl::Keys("⌘⌥B")),
            line("Settings", "", Ctl::Keys("⌘,")),
        ]),
    ] },
    Page { id: "privacy", title: "Privacy", icon: IconName::Eye, scope: Scope::Device, groups: &[
        group("", &[
            found_by("Share anonymous usage", "Which parts of Kuvo are used and how often. Never what you write, your files or your names.", Ctl::Switch(true), "telemetry analytics"),
            line("What's sent", "Each kind of event, with an example.", Ctl::Button("Show What's Sent…", Style::Plain)),
            line("Privacy page", "kuvo.run/privacy", Ctl::Opens("")),
        ]),
    ] },
    Page { id: "updates", title: "Updates", icon: IconName::Refresh, scope: Scope::Device, groups: &[
        group("This app", &[
            found_by("Kuvo 0.8.0", "Checked 2 hours ago.", Ctl::Button("Check Now", Style::Plain), "version"),
            line("Check automatically", "", Ctl::Switch(true)),
            line("Download automatically", "", Ctl::Switch(true)),
            found_by("Get betas", "Try what's next before everyone else.", Ctl::Switch(false), "beta channel"),
        ]),
        group("Kuvo on your computers", &[
            line("All on 0.8.0", "This Mac, devbox and studio update together.", Ctl::Button("Check for Updates", Style::Plain)),
        ]),
    ] },
    Page { id: "instructions", title: "Agents", icon: IconName::Bot, scope: Scope::Setup, groups: &[
        Group { label: "Instructions for every session", words: "Given to every coding agent as a session starts, on all your computers.", rows: &[
            found_by("", "", Ctl::Area("Answer in Turkish when I write in Turkish.\nUse pnpm, never npm.\nKeep commits small, with plain messages."), "instructions rules agents.md claude.md prompt"),
        ] },
        group("Kept on each computer", &[
            line("Agent, model and mode for new sessions", "Each computer has its own sign-ins, so each keeps its own.", Ctl::Opens("This Mac › Agents")),
            line("Each agent's own instructions", "In the agent's editor.", Ctl::Opens("This Mac › Agents")),
        ]),
    ] },
    Page { id: "clock", title: "Clock", icon: IconName::Clock, scope: Scope::Setup, groups: &[
        group("", &[
            found_by("Time zone", "When bots wake up and when wake-ups are shown.", Ctl::Menu("Europe/Istanbul (GMT+3)"), "timezone schedule wake"),
        ]),
    ] },
    Page { id: "this-mac", title: COMPUTER, icon: IconName::Computer, scope: Scope::Computer, groups: &[
        group("Kuvo here", &[
            line("Running", "Kuvo 0.8.0 · started at login.", Ctl::Button("Restart", Style::Plain)),
            line("Reaches your other computers", "Through Kuvo's relay.", Ctl::Text("devbox, studio")),
        ]),
        group("While agents work", &[
            found_by("Keep this Mac awake", "The display can still sleep. Kuvo lets go when no agent is working.", Ctl::Switch(true), "sleep prevent idle caffeinate awake"),
            found_by("Also on battery", "", Ctl::Switch(false), "sleep battery laptop"),
        ]),
        group("Your computers", &[
            line("Let your devices connect", "Your other computers can open This Mac's sessions.", Ctl::Switch(true)),
            line("Other computers may start work here", "\"Runs on\" can pick This Mac.", Ctl::Switch(true)),
            line("Coding agents update themselves", "Claude Code, Codex and the others, when no session uses them.", Ctl::Switch(true)),
        ]),
        group("What macOS allows", &[
            line("Files in your folders", "", Ctl::Text("Allowed")),
            line("Notifications", "", Ctl::Text("Allowed")),
        ]),
        group("Leave", &[
            found_by("Stop Kuvo here…", "Sessions here stop and your other computers can't reach This Mac until it starts again.", Ctl::Button("Stop Kuvo…", Style::Plain), "quit shut down"),
            found_by("Remove Kuvo from this computer…", "Deletes Kuvo's folder, its sessions and sign-ins here. Your projects stay.", Ctl::Button("Remove Kuvo…", Style::Danger), "uninstall delete"),
        ]),
    ] },
    Page { id: "accounts", title: "Accounts", icon: IconName::User, scope: Scope::Computer, groups: &[
        group("Coding agents", &[
            line("Claude Code", "sam@example.com", Ctl::Text("Signed in")),
            line("Codex", "ChatGPT Plus", Ctl::Text("Signed in")),
            line("Gemini", "", Ctl::Button("Sign In…", Style::Plain)),
        ]),
        group("Providers", &[
            line("OpenCode Go", "Key ending 4f2a", Ctl::Text("Added")),
            line("Add a provider", "Anthropic, OpenAI, OpenRouter and more.", Ctl::Button("Add…", Style::Plain)),
        ]),
        group("Usage", &[
            line("Tell me near a limit", "At 80% of a plan's limit.", Ctl::Switch(true)),
        ]),
    ] },
    Page { id: "agents", title: "Agents", icon: IconName::Bot, scope: Scope::Computer, groups: &[
        group("New sessions", &[
            found_by("Agent", "", Ctl::Menu("Claude Code"), "default"),
            found_by("Model", "", Ctl::Menu("Opus 5.5"), "default model"),
            found_by("Thinking", "", Ctl::Segments(&["Low", "Medium", "High"], 1), "effort reasoning"),
            found_by("Mode", "", Ctl::Menu("Ask before edits"), "permissions plan"),
        ]),
        group("Conversations", &[
            line("Summarize at", "A long conversation is summarized to keep going.", Ctl::Field("150,000 tokens")),
            line("Custom Auto", "Models to fall back on, in order.", Ctl::Opens("2 lists")),
        ]),
        group("Agents", &[
            line("Built-in and yours", "", Ctl::Opens("6 agents")),
            found_by("MCP servers", "Added in Marketplace › Apps.", Ctl::Opens("Marketplace"), "mcp tools servers"),
        ]),
    ] },
    Page { id: "permissions", title: "Permissions", icon: IconName::Shield, scope: Scope::Computer, groups: &[
        group("", &[
            line("Full Access", "Agents here do anything without asking.", Ctl::Text("Off")),
        ]),
        group("When the agent wants to", &[
            line("Edit files", "", Ctl::Menu("Ask")),
            line("Run commands", "", Ctl::Menu("Ask")),
            line("Read the web", "", Ctl::Menu("Allow")),
        ]),
    ] },
    Page { id: "projects", title: "Projects", icon: IconName::Folder, scope: Scope::Computer, groups: &[
        group("Git", &[
            line("Branch prefix", "", Ctl::Field("kuvo/")),
            line("Draft pull requests", "", Ctl::Switch(false)),
        ]),
        group("Worktrees", &[
            line("Folder", "", Ctl::Field("~/.kuvo-code/worktrees")),
            line("Remove unused worktrees…", "Archived sessions' worktrees with nothing uncommitted.", Ctl::Button("Remove Unused…", Style::Plain)),
        ]),
        group("New projects", &[
            line("Folder", "", Ctl::Field("~/Projects")),
        ]),
    ] },
    Page { id: "browser", title: "Browser", icon: IconName::Globe, scope: Scope::Computer, groups: &[
        group("", &[
            line("Search with", "", Ctl::Menu("DuckDuckGo")),
            line("Close tabs agents left", "After a day unused.", Ctl::Switch(true)),
            line("Save sign-ins", "", Ctl::Switch(true)),
        ]),
    ] },
    Page { id: "vault", title: "Vault", icon: IconName::Hand, scope: Scope::Computer, groups: &[
        group("", &[
            line("Items", "Keys and passwords agents may use without seeing them.", Ctl::Opens("4 items")),
        ]),
    ] },
    Page { id: "storage", title: "Storage", icon: IconName::Drive, scope: Scope::Computer, groups: &[
        group("Used", &[
            line("Kuvo's folder", "~/.kuvo-code · 7.3 GB", Ctl::Used(&[("Sessions", 2.1), ("Worktrees", 3.4), ("Copies", 1.2), ("Logs", 0.6)])),
        ]),
        group("Clean up", &[
            found_by("Clean up old sessions…", "Sessions not opened in 90 days. Pinned ones stay.", Ctl::Button("Clean Up…", Style::Plain), "delete free space disk"),
            found_by("Delete logs", "640 MB", Ctl::Button("Delete Logs", Style::Plain), "disk free space"),
            line("Copies to keep", "Earlier versions of changed files.", Ctl::TextButton("Up to 5 GB", "Clear")),
        ]),
    ] },
    Page { id: "advanced", title: "Advanced", icon: IconName::Sliders, scope: Scope::Computer, groups: &[
        group("", &[
            line("Settings file", "Everything not on a page.", Ctl::Button("Open…", Style::Plain)),
            line("Logs", "", Ctl::Button("Show in Finder", Style::Plain)),
            line("Diagnostics", "For a bug report.", Ctl::Button("Copy", Style::Plain)),
            line("Reset to defaults…", "This Mac's settings. Yours stay.", Ctl::Button("Reset…", Style::Danger)),
        ]),
    ] },
];

fn page_of(id: &str) -> &'static Page {
    PAGES.iter().find(|page| page.id == id).unwrap_or(&PAGES[0])
}

fn matches(line: &Line, query: &str) -> bool {
    [line.title, line.detail, line.aliases].iter().any(|words| words.to_lowercase().contains(query))
}

fn page_matches(page: &Page, query: &str) -> bool {
    page.title.to_lowercase().contains(query) || page.groups.iter().flat_map(|group| group.rows).any(|line| matches(line, query))
}

impl SettingsView {
    /// The draft's sidebar: the search, then the three headings and their pages.
    pub(super) fn draft_sidebar(&mut self, draft: Draft, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let query = self.query.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (scope, heading, note) in [(Scope::Device, "You", "this device"), (Scope::Setup, "Your setup", "all your computers"), (Scope::Computer, "Computer", "")] {
            let pages: Vec<&Page> = PAGES.iter().filter(|page| page.scope == scope && (query.is_empty() || page_matches(page, &query))).collect();
            if pages.is_empty() {
                continue;
            }
            rows.push(match (draft.look, scope) {
                (Look::Lines, Scope::Computer) => div()
                    .id("draft-heading-computer")
                    .debug_selector(|| "draft-heading-computer".into())
                    .mt(space::S3)
                    .h(px(28.))
                    .pl(space::S2)
                    .pr(space::S1)
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .rounded(radius::SMALL)
                    .cursor_pointer()
                    .hover(|d| d.bg(c.hover))
                    .text_role(TextRole::Meta)
                    .child(div().text_color(c.text_faint).child("Computer:"))
                    .child(div().text_color(c.text).medium().child(COMPUTER))
                    .child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(c.icon))
                    .into_any_element(),
                (Look::Lines, _) => div()
                    .mt(space::S3)
                    .h(px(28.))
                    .pl(space::S2)
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .text_role(TextRole::Meta)
                    .child(div().text_color(c.text_faint).child(heading))
                    .child(div().text_color(c.text_faint).opacity(0.7).child(format!("· {note}")))
                    .into_any_element(),
                (Look::Cards, Scope::Computer) => div()
                    .flex()
                    .flex_col()
                    .child(SectionHeader::new("draft-heading-computer", heading))
                    .child(
                        div()
                            .id("draft-picker")
                            .debug_selector(|| "draft-picker".into())
                            .mt(space::S1)
                            .mb(space::S1)
                            .h(px(34.))
                            .px(space::S2)
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .rounded(radius::NAV)
                            .border_1()
                            .border_color(c.border_strong)
                            .bg(c.card)
                            .cursor_pointer()
                            .child(Icon::new(IconName::Computer).color(c.icon))
                            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(COMPUTER))
                            .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("3 computers"))
                            .child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(c.icon)),
                    )
                    .into_any_element(),
                (Look::Cards, _) => div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr(space::S2)
                    .child(div().flex_1().child(SectionHeader::new(SharedString::from(format!("draft-heading-{heading}")), heading)))
                    .child(div().pt(space::S2).text_ui(TypeSize::Caption).text_color(c.text_faint).child(note))
                    .into_any_element(),
            });
            for page in pages {
                let id = page.id;
                let selector = format!("draft-page-{id}");
                let open = draft.page == id && query.is_empty();
                let row = NavRow::new(SharedString::from(selector.clone()), page.title).icon(page.icon).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(draft) = &mut this.draft {
                        draft.page = id;
                    }
                    this.search.update(cx, |field, cx| field.set_text("", cx));
                    this.query.clear();
                    cx.notify();
                }));
                rows.push(div().debug_selector(move || selector).pb(space::S0_5).child(div().rounded(radius::NAV).when(open, |d| d.bg(c.selected)).child(row)).into_any_element());
            }
        }
        if rows.is_empty() {
            rows.push(div().px(space::S2).pt(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child("No settings match.").into_any_element());
        }
        div()
            .id("settings-sidebar")
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_none().px(space::S3).pt(space::S3).pb(space::S1).flex().flex_col().gap(space::S2)
                    .child(div().pl(space::S1).h(px(36.)).flex().items_center().text_role(TextRole::PaneTitle).text_color(c.text).child("Settings"))
                    .child(
                        div()
                            .debug_selector(|| "settings-search".into())
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .h(px(36.))
                            .mx(space::S1)
                            .px(space::S3)
                            .rounded(radius::POPOVER)
                            .bg(c.background)
                            .border_1()
                            .border_color(c.border)
                            .child(Icon::new(IconName::Search).color(c.icon))
                            .child(div().flex_1().min_w_0().child(self.search.clone())),
                    ),
            )
            .child(div().id("settings-sections").flex_1().min_h_0().overflow_y_scroll().px(space::S2).pb(space::S4).children(rows))
            .into_any_element()
    }

    /// The draft's page: the page open, or what the search finds on every page.
    pub(super) fn draft_page(&mut self, draft: Draft, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let query = self.query.clone();
        let mut body: Vec<AnyElement> = Vec::new();
        if query.is_empty() {
            let page = page_of(draft.page);
            body.push(title(page, draft.look, cx));
            for (ix, group) in page.groups.iter().enumerate() {
                body.push(group_drawn(&format!("{}-{ix}", page.id), group, group.rows.iter().collect(), draft.look, cx));
            }
        } else {
            body.push(div().pt(space::S8).text_ui(TypeSize::Title).medium().text_color(c.text).child(format!("Settings with “{query}”")).into_any_element());
            for page in PAGES {
                for (ix, group) in page.groups.iter().enumerate() {
                    let found: Vec<&Line> = group.rows.iter().filter(|line| matches(line, &query)).collect();
                    if found.is_empty() {
                        continue;
                    }
                    let place = match page.scope {
                        Scope::Device => format!("You › {}", page.title),
                        Scope::Setup => format!("Your setup › {}", page.title),
                        Scope::Computer if page.id == "this-mac" => COMPUTER.to_owned(),
                        Scope::Computer => format!("{COMPUTER} › {}", page.title),
                    };
                    let place = if group.label.is_empty() { place } else { format!("{place} › {}", group.label) };
                    let shown = Group { label: "", words: "", rows: &[] };
                    body.push(div().pt(space::S6).pb(space::S2).flex().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted)
                        .child(Icon::new(page.icon).size(IconSize::Nav).color(c.icon))
                        .child(place)
                        .into_any_element());
                    body.push(group_drawn(&format!("hit-{}-{ix}", page.id), &shown, found, draft.look, cx));
                }
            }
        }
        body.push(div().h(space::S10).into_any_element());
        div()
            .id("settings-page")
            .debug_selector(|| "settings-page".into())
            .size_full()
            .bg(c.sidebar)
            .overflow_y_scroll()
            .child(div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(super::PAGE_WIDTH)).flex().flex_col().children(body)))
            .into_any_element()
    }
}

/// A page's title, and where its settings are kept.
fn title(page: &Page, look: Look, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let (icon, kept) = match page.scope {
        Scope::Device => (IconName::User, "On this device".to_owned()),
        Scope::Setup => (IconName::Globe, "On all your computers".to_owned()),
        Scope::Computer => (IconName::Computer, format!("On {COMPUTER}")),
    };
    let name = div().text_ui(TypeSize::Title).medium().text_color(c.text).child(page.title);
    match look {
        Look::Lines => div()
            .pt(space::S8)
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(name)
            .child(div().flex().items_center().gap(space::S1_5).text_ui(TypeSize::Small).text_color(c.text_muted).child(Icon::new(icon).size(IconSize::Nav).color(c.icon)).child(kept))
            .into_any_element(),
        Look::Cards => div()
            .pt(space::S8)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::S3)
            .child(name)
            .child(
                div()
                    .debug_selector(|| "draft-kept".into())
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .h(px(26.))
                    .px(space::S3)
                    .rounded(radius::PILL)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.card)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .child(Icon::new(icon).size(IconSize::Indicator).color(c.icon))
                    .child(kept),
            )
            .into_any_element(),
    }
}

/// A group: its label and words, then its rows (flat with hairlines, or in one card).
fn group_drawn(key: &str, group: &Group, rows: Vec<&Line>, look: Look, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let count = rows.len();
    let drawn: Vec<AnyElement> = rows.into_iter().enumerate().map(|(ix, line)| row(&format!("{key}-{ix}"), line, ix + 1 == count, look, cx)).collect();
    let heading = (!group.label.is_empty() || !group.words.is_empty()).then(|| {
        let label = match look {
            Look::Lines => div().text_role(TextRole::Meta).text_color(c.text_faint).child(group.label),
            Look::Cards => div().text_ui(TypeSize::Body).medium().text_color(c.text).child(group.label),
        };
        div()
            .pb(match look { Look::Lines => space::S1, Look::Cards => space::S2 })
            .flex()
            .flex_col()
            .gap(space::S0_5)
            .when(!group.label.is_empty(), |d| d.child(label))
            .when(!group.words.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(group.words)))
    });
    let rows = div().flex().flex_col().children(drawn);
    div()
        .pt(match look { Look::Lines => space::S5, Look::Cards => space::S6 })
        .flex()
        .flex_col()
        .children(heading)
        .child(match look {
            Look::Lines => rows.border_t_1().border_color(c.border),
            Look::Cards => rows.rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).px(space::S5),
        })
        .into_any_element()
}

fn row(key: &str, line: &Line, last: bool, look: Look, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(space::S0_5)
        .when(!line.title.is_empty(), |d| d.child(div().text_ui(TypeSize::Body).when(look == Look::Cards, |d| d.medium()).text_color(c.text).child(line.title)))
        .when(!line.detail.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line.detail)));
    let wide = matches!(line.control, Ctl::Area(_) | Ctl::Used(_));
    let control = control(key, line.control, cx);
    let (pad, rule) = match look {
        Look::Lines => (space::S3, true),
        Look::Cards => (space::S4, !last),
    };
    div()
        .py(pad)
        .when(rule, |d| d.border_b_1().border_color(c.border))
        .flex()
        .gap(space::S3)
        .when(wide, |d| d.flex_col().items_start())
        .when(!wide, |d| d.items_center())
        .when(!line.title.is_empty() || !line.detail.is_empty(), |d| d.child(words))
        .child(div().when(wide, |d| d.w_full()).flex_none().child(control))
        .into_any_element()
}

fn boxed(cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    div().rounded(radius::NAV).border_1().border_color(c.border_strong).bg(c.card)
}

fn control(key: &str, control: Ctl, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = |part: &str| SharedString::from(format!("draft-{key}-{part}"));
    match control {
        Ctl::Switch(on) => Switch::new(id("switch"), on).on_change(|_, _, _| {}).into_any_element(),
        Ctl::Menu(shown) => boxed(cx)
            .min_w(px(180.))
            .h(px(32.))
            .px(space::S3)
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(shown))
            .child(div().flex().flex_none().flex_col().child(Icon::new(IconName::ChevronUp).size(IconSize::Indicator).color(c.icon)).child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(c.icon)))
            .into_any_element(),
        Ctl::Segments(choices, chosen) => div()
            .flex()
            .items_center()
            .gap(space::S0_5)
            .p(px(2.))
            .rounded(radius::NAV)
            .bg(c.sunken)
            .children(choices.iter().enumerate().map(|(ix, label)| {
                div()
                    .px(space::S3)
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .rounded(radius::SMALL)
                    .text_ui(TypeSize::Small)
                    .when(ix == chosen, |d| d.bg(c.card).text_color(c.text).medium().shadow(cx.theme().card_shadow()))
                    .when(ix != chosen, |d| d.text_color(c.text_muted))
                    .child(*label)
            }))
            .into_any_element(),
        Ctl::Field(value) => boxed(cx).w(px(240.)).h(px(32.)).px(space::S3).flex().items_center().text_ui(TypeSize::Small).text_color(c.text).child(value).into_any_element(),
        Ctl::Area(text) => boxed(cx)
            .w_full()
            .min_h(px(120.))
            .px(space::S3)
            .py(space::S2)
            .flex()
            .flex_col()
            .gap(space::S1)
            .text_ui(TypeSize::Body)
            .text_color(c.text)
            .children(text.lines().map(|line| div().child(line)))
            .into_any_element(),
        Ctl::Button(label, Style::Plain) => Button::new(id("button"), label).size(ButtonSize::Small).into_any_element(),
        Ctl::Button(label, Style::Danger) => Button::new(id("button"), label).destructive().size(ButtonSize::Small).into_any_element(),
        Ctl::Text(words) => div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element(),
        Ctl::TextButton(words, label) => div()
            .flex()
            .items_center()
            .gap(space::S3)
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words))
            .child(Button::new(id("button"), label).size(ButtonSize::Small))
            .into_any_element(),
        Ctl::Opens(words) => div()
            .flex()
            .items_center()
            .gap(space::S2)
            .when(!words.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words)))
            .child(Icon::new(if words.is_empty() { IconName::External } else { IconName::ChevronRight }).color(c.icon))
            .into_any_element(),
        Ctl::Keys(keys) => div().px(space::S2).h(px(24.)).flex().items_center().rounded(radius::SMALL).bg(c.sunken).text_ui(TypeSize::Small).text_color(c.text).child(keys).into_any_element(),
        Ctl::Used(parts) => used(parts, cx),
    }
}

/// Kuvo's folder by what's in it: one bar, then each part's dot, name and size.
fn used(parts: &[(&'static str, f32)], cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let total: f32 = parts.iter().map(|(_, size)| size).sum();
    let color = |ix: usize| -> Hsla { super::page::part_color(ix, parts.len() + 1, cx) };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(space::S2)
        .child(
            div().w_full().h(px(8.)).flex().rounded(radius::PILL).overflow_hidden().bg(c.sunken)
                .children(parts.iter().enumerate().map(|(ix, (_, size))| div().h_full().w(gpui::relative(size / total)).bg(color(ix)))),
        )
        .child(div().flex().flex_wrap().gap(space::S4).children(parts.iter().enumerate().map(|(ix, (name, size))| {
            div().flex().items_center().gap(space::S1_5).text_ui(TypeSize::Small)
                .child(div().size(px(8.)).rounded(radius::PILL).bg(color(ix)))
                .child(div().text_color(c.text).child(*name))
                .child(div().text_color(c.text_muted).child(format!("{size:.1} GB")))
        })))
        .into_any_element()
}
