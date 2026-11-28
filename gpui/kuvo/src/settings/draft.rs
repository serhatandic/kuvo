//! A draft of the new Settings (#5111): one sidebar with the search on top, this app's topics, then
//! your computers by name. A computer opens its own page, its parts as tabs along the top. Only
//! what's shared by all your computers says so ("All your computers"); everything else in the
//! topics is this app's. Each page is filled with the rows it will have, drawn from stand-in
//! values: nothing here is read from or sent to a box yet. Shown only when `KUVO_SETTINGS_DRAFT` is
//! set; without it, Settings is as it was.

use gpui::{AnyElement, App, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    button::{Button, ButtonSize},
    row::{NavRow, SectionHeader},
    small::Switch,
    theme::{radius, space},
};

use super::SettingsView;

/// Where the draft is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// One of this app's topics, by id.
    Topic(&'static str),
    /// A computer (by its place in the list) at one of its tabs, by id.
    Computer(usize, &'static str),
}

/// The draft shown.
#[derive(Clone, Copy, Debug)]
pub struct Draft {
    pub at: At,
}

impl Draft {
    /// The draft, if the environment asks for it.
    pub fn from_env() -> Option<Draft> {
        std::env::var_os("KUVO_SETTINGS_DRAFT").map(|_| Draft { at: At::Topic("general") })
    }

    /// The open page's name, for the window's title.
    pub fn title(&self) -> SharedString {
        match self.at {
            At::Topic(id) => topic(id).title.into(),
            At::Computer(ix, tab) => format!("{} · {}", COMPUTERS[ix].name, tab_of(tab).title).into(),
        }
    }
}

/// A computer of yours, as the stand-in lists them.
struct Machine {
    name: &'static str,
    /// What it runs, beside its name ("Linux"); none for the Mac this app is on.
    kind: &'static str,
    mac: bool,
    reached: bool,
}

const COMPUTERS: &[Machine] = &[
    Machine { name: "This Mac", kind: "", mac: true, reached: true },
    Machine { name: "lokum", kind: "Linux", mac: false, reached: true },
    Machine { name: "devbox", kind: "Linux", mac: false, reached: false },
];

struct Page {
    id: &'static str,
    title: &'static str,
    icon: IconName,
    groups: &'static [Group],
}

struct Group {
    label: &'static str,
    words: &'static str,
    /// The same on all your computers.
    shared: bool,
    /// Only on a Mac.
    mac: bool,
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
    Group { label, words: "", shared: false, mac: false, rows }
}

/// This app's topics, in the sidebar's order.
const TOPICS: &[Page] = &[
    Page { id: "general", title: "General", icon: IconName::Settings, groups: &[
        group("Writing", &[
            found_by("Send with", "The other one starts a new line.", Ctl::Segments(&["Return", "⌘Return"], 0), "enter send key keyboard"),
        ]),
        group("Opening", &[
            found_by("Open files in", "Code and text files the agents show you.", Ctl::Menu("Visual Studio Code"), "editor"),
            line("Side panel starts with", "What a session's panel shows first.", Ctl::Menu("Changes")),
            found_by("Show Kuvo in the menu bar", "Sessions that need you, and New Session.", Ctl::Switch(true), "tray status"),
        ]),
        Group { label: "Clock", words: "", shared: true, mac: false, rows: &[
            found_by("Time zone", "When bots wake up, and how wake-ups are shown.", Ctl::Menu("Europe/Istanbul (GMT+3)"), "timezone schedule wake clock"),
        ] },
    ] },
    Page { id: "appearance", title: "Appearance", icon: IconName::Sun, groups: &[
        group("", &[
            found_by("Theme", "", Ctl::Segments(&["Light", "Dark", "System"], 2), "dark mode light mode"),
            found_by("Text size", "", Ctl::Segments(&["Small", "Default", "Larger"], 1), "font zoom"),
            found_by("Dotted background", "Faint dots behind conversations and pages.", Ctl::Switch(true), "dots pattern"),
            line("Agent's steps", "Every step an agent takes, or a summary of them.", Ctl::Segments(&["All", "Summary"], 0)),
        ]),
    ] },
    Page { id: "notifications", title: "Notifications", icon: IconName::Bell, groups: &[
        group("Tell me when", &[
            found_by("A session finishes", "", Ctl::Menu("When Kuvo is in the background"), "done alert"),
            found_by("A session needs you", "A question or a permission to give.", Ctl::Menu("Always"), "ask question permission alert"),
            line("Bots and group chats", "A bot finishes, or someone writes in a group chat.", Ctl::Menu("When Kuvo is in the background")),
        ]),
        group("How", &[
            found_by("Play a sound", "", Ctl::Switch(true), "sound chime"),
            line("Count on the Dock icon", "Sessions that need you.", Ctl::Switch(true)),
            line("System settings", "Banners, alerts and Focus are macOS's.", Ctl::Button("Open System Settings…", Style::Plain)),
        ]),
    ] },
    Page { id: "keyboard", title: "Keyboard", icon: IconName::Grid, groups: &[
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
    Page { id: "privacy", title: "Privacy", icon: IconName::Eye, groups: &[
        group("", &[
            found_by("Share anonymous usage", "Which parts of Kuvo are used and how often. Never what you write, your files or your names.", Ctl::Switch(true), "telemetry analytics"),
            line("What's sent", "Each kind of event, with an example.", Ctl::Button("Show What's Sent…", Style::Plain)),
            line("Privacy page", "kuvo.run/privacy", Ctl::Opens("")),
        ]),
    ] },
    Page { id: "updates", title: "Updates", icon: IconName::Refresh, groups: &[
        group("This app", &[
            found_by("Kuvo 0.8.0", "Checked 2 hours ago.", Ctl::Button("Check Now", Style::Plain), "version"),
            line("Check automatically", "", Ctl::Switch(true)),
            line("Download automatically", "", Ctl::Switch(true)),
            found_by("Get betas", "Try what's next before everyone else.", Ctl::Switch(false), "beta channel"),
        ]),
        group("Kuvo on your computers", &[
            line("All on 0.8.0", "Your computers update together.", Ctl::Button("Check for Updates", Style::Plain)),
        ]),
    ] },
    Page { id: "agents", title: "Agents", icon: IconName::Bot, groups: &[
        Group { label: "Instructions for every session", words: "Given to every coding agent as a session starts.", shared: true, mac: false, rows: &[
            found_by("", "", Ctl::Area("Answer in Turkish when I write in Turkish.\nUse pnpm, never npm.\nKeep commits small, with plain messages."), "instructions rules agents.md claude.md prompt"),
        ] },
        group("On each computer", &[
            line("Agent, model and mode for new sessions", "Each computer has its own sign-ins, so each keeps its own.", Ctl::Opens("A computer's Agents tab")),
        ]),
    ] },
];

/// A computer's tabs, in order.
const TABS: &[Page] = &[
    Page { id: "overview", title: "Overview", icon: IconName::Computer, groups: &[
        group("Kuvo here", &[
            line("Running", "Kuvo 0.8.0 · starts at login.", Ctl::Button("Restart", Style::Plain)),
            line("Reaches your other computers", "Through Kuvo's relay.", Ctl::Text("lokum, devbox")),
        ]),
        group("While agents work", &[
            found_by("Keep this computer awake", "The display can still sleep. Kuvo lets go when no agent is working.", Ctl::Switch(true), "sleep prevent idle caffeinate awake"),
            found_by("Also on battery", "", Ctl::Switch(false), "sleep battery laptop"),
        ]),
        group("Your computers", &[
            line("Let your devices connect", "Your other computers can open its sessions.", Ctl::Switch(true)),
            line("Other computers may start work here", "\"Runs on\" can pick it.", Ctl::Switch(true)),
            line("Coding agents update themselves", "Claude Code, Codex and the others, when no session uses them.", Ctl::Switch(true)),
        ]),
        Group { label: "What macOS allows", words: "", shared: false, mac: true, rows: &[
            line("Files in your folders", "", Ctl::Text("Allowed")),
            line("Notifications", "", Ctl::Text("Allowed")),
        ] },
        group("Leave", &[
            found_by("Stop Kuvo here…", "Sessions here stop, and your other computers can't reach it until it starts again.", Ctl::Button("Stop Kuvo…", Style::Plain), "quit shut down"),
            found_by("Remove Kuvo from this computer…", "Deletes Kuvo's folder, its sessions and sign-ins here. Your projects stay.", Ctl::Button("Remove Kuvo…", Style::Danger), "uninstall delete"),
        ]),
    ] },
    Page { id: "accounts", title: "Accounts", icon: IconName::User, groups: &[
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
    Page { id: "agents", title: "Agents", icon: IconName::Bot, groups: &[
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
    Page { id: "permissions", title: "Permissions", icon: IconName::Shield, groups: &[
        group("", &[
            line("Full Access", "Agents here do anything without asking.", Ctl::Text("Off")),
        ]),
        group("When the agent wants to", &[
            line("Edit files", "", Ctl::Menu("Ask")),
            line("Run commands", "", Ctl::Menu("Ask")),
            line("Read the web", "", Ctl::Menu("Allow")),
        ]),
    ] },
    Page { id: "projects", title: "Projects", icon: IconName::Folder, groups: &[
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
    Page { id: "browser", title: "Browser", icon: IconName::Globe, groups: &[
        group("", &[
            line("Search with", "", Ctl::Menu("DuckDuckGo")),
            line("Close tabs agents left", "After a day unused.", Ctl::Switch(true)),
            line("Save sign-ins", "", Ctl::Switch(true)),
        ]),
    ] },
    Page { id: "vault", title: "Vault", icon: IconName::Hand, groups: &[
        group("", &[
            line("Items", "Keys and passwords agents may use without seeing them.", Ctl::Opens("4 items")),
        ]),
    ] },
    Page { id: "storage", title: "Storage", icon: IconName::Drive, groups: &[
        group("Used", &[
            line("Kuvo's folder", "~/.kuvo-code · 7.3 GB", Ctl::Used(&[("Sessions", 2.1), ("Worktrees", 3.4), ("Copies", 1.2), ("Logs", 0.6)])),
        ]),
        group("Clean up", &[
            found_by("Clean up old sessions…", "Sessions not opened in 90 days. Pinned ones stay.", Ctl::Button("Clean Up…", Style::Plain), "delete free space disk"),
            found_by("Delete logs", "640 MB", Ctl::Button("Delete Logs", Style::Plain), "disk free space"),
            line("Copies to keep", "Earlier versions of changed files.", Ctl::TextButton("Up to 5 GB", "Clear")),
        ]),
    ] },
    Page { id: "advanced", title: "Advanced", icon: IconName::Sliders, groups: &[
        group("", &[
            line("Settings file", "Everything not on a page.", Ctl::Button("Open…", Style::Plain)),
            line("Logs", "", Ctl::Button("Show", Style::Plain)),
            line("Diagnostics", "For a bug report.", Ctl::Button("Copy", Style::Plain)),
            line("Reset to defaults…", "This computer's settings. This app's stay.", Ctl::Button("Reset…", Style::Danger)),
        ]),
    ] },
];

fn topic(id: &str) -> &'static Page {
    TOPICS.iter().find(|page| page.id == id).unwrap_or(&TOPICS[0])
}

fn tab_of(id: &str) -> &'static Page {
    TABS.iter().find(|page| page.id == id).unwrap_or(&TABS[0])
}

fn matches(line: &Line, query: &str) -> bool {
    [line.title, line.detail, line.aliases].iter().any(|words| words.to_lowercase().contains(query))
}

fn groups_of(page: &'static Page, mac: bool) -> impl Iterator<Item = &'static Group> {
    page.groups.iter().filter(move |group| mac || !group.mac)
}

/// What a search finds: where each group with a hit is (the computer searched is this app's).
fn found(query: &str) -> Vec<(At, &'static Page, &'static Group, Vec<&'static Line>)> {
    let topics = TOPICS.iter().map(|page| (At::Topic(page.id), page));
    let tabs = TABS.iter().map(|page| (At::Computer(0, page.id), page));
    topics
        .chain(tabs)
        .flat_map(|(at, page)| groups_of(page, true).map(move |group| (at, page, group)))
        .filter_map(|(at, page, group)| {
            let lines: Vec<&Line> = group.rows.iter().filter(|line| matches(line, query)).collect();
            (!lines.is_empty()).then_some((at, page, group, lines))
        })
        .collect()
}

impl SettingsView {
    fn go(&mut self, at: At, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.draft {
            draft.at = at;
        }
        self.search.update(cx, |field, cx| field.set_text("", cx));
        self.query.clear();
        cx.notify();
    }

    /// The draft's sidebar: the search, this app's topics, then your computers.
    pub(super) fn draft_sidebar(&mut self, draft: Draft, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let query = self.query.clone();
        let hits = if query.is_empty() { Vec::new() } else { found(&query) };
        let shows = |at: At| query.is_empty() || hits.iter().any(|(hit, ..)| match (hit, at) {
            (At::Computer(a, _), At::Computer(b, _)) => *a == b,
            _ => *hit == at,
        });
        let open = |at: At| query.is_empty() && match (draft.at, at) {
            (At::Computer(a, _), At::Computer(b, _)) => a == b,
            (shown, at) => shown == at,
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let nav = |selector: String, row: NavRow, open: bool| -> AnyElement {
            div().debug_selector(move || selector).pb(space::S0_5).child(div().rounded(radius::NAV).when(open, |d| d.bg(c.selected)).child(row)).into_any_element()
        };
        for page in TOPICS.iter().filter(|page| shows(At::Topic(page.id))) {
            let at = At::Topic(page.id);
            let selector = format!("draft-topic-{}", page.id);
            let row = NavRow::new(SharedString::from(selector.clone()), page.title).icon(page.icon).on_click(cx.listener(move |this, _, _, cx| this.go(at, cx)));
            rows.push(nav(selector, row, open(at)));
        }
        let computers: Vec<usize> = (0..COMPUTERS.len()).filter(|ix| shows(At::Computer(*ix, "overview"))).collect();
        if !computers.is_empty() {
            rows.push(div().pt(space::S2).child(SectionHeader::new("draft-computers", "Computers")).into_any_element());
        }
        for ix in computers {
            let machine = &COMPUTERS[ix];
            let at = At::Computer(ix, "overview");
            let selector = format!("draft-computer-{}", machine.name);
            let dot = div().size(px(7.)).rounded(radius::PILL).bg(if machine.reached { c.success } else { c.text_faint });
            let row = NavRow::new(SharedString::from(selector.clone()), machine.name)
                .icon(if machine.mac { IconName::Computer } else { IconName::Terminal })
                .muted(!machine.reached)
                .trailing(div().flex().items_center().gap(space::S2).when(!machine.reached, |d| d.child(div().text_role(TextRole::Meta).text_color(c.text_faint).child("away"))).child(dot))
                .on_click(cx.listener(move |this, _, _, cx| this.go(at, cx)));
            rows.push(nav(selector, row, open(at)));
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
                div().flex_none().px(space::S3).pt(space::S3).pb(space::S2).flex().flex_col().gap(space::S2)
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

    /// The draft's page: a topic, a computer at one of its tabs, or what the search finds.
    pub(super) fn draft_page(&mut self, draft: Draft, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let query = self.query.clone();
        let mut body: Vec<AnyElement> = Vec::new();
        if !query.is_empty() {
            body.push(div().pt(space::S8).text_ui(TypeSize::Title).medium().text_color(c.text).child(format!("Settings with “{query}”")).into_any_element());
            for (n, (at, page, group, lines)) in found(&query).into_iter().enumerate() {
                let place = match at {
                    At::Topic(_) => page.title.to_owned(),
                    At::Computer(ix, _) => format!("{} › {}", COMPUTERS[ix].name, page.title),
                };
                let place = if group.label.is_empty() { place } else { format!("{place} › {}", group.label) };
                let selector = format!("draft-hit-{n}");
                let heading = div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .pt(space::S6)
                    .pb(space::S2)
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .cursor_pointer()
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .hover(|d| d.text_color(c.text))
                    .child(Icon::new(page.icon).size(IconSize::Nav).color(c.icon))
                    .child(place)
                    .child(Icon::new(IconName::ArrowRight).size(IconSize::Nav).color(c.icon))
                    .when(group.shared, |d| d.child(div().flex_1()).child(shared_mark(cx)))
                    .on_click(cx.listener(move |this, _, _, cx| this.go(at, cx)));
                body.push(heading.into_any_element());
                body.push(card(&format!("hit-{n}"), lines, cx));
            }
        } else {
            let (page, mac) = match draft.at {
                At::Topic(id) => {
                    body.push(div().pt(space::S8).text_ui(TypeSize::Title).medium().text_color(c.text).child(topic(id).title).into_any_element());
                    (topic(id), true)
                }
                At::Computer(ix, tab) => {
                    body.push(computer_head(ix, tab, cx));
                    (tab_of(tab), COMPUTERS[ix].mac)
                }
            };
            for (ix, group) in groups_of(page, mac).enumerate() {
                body.push(group_drawn(&format!("{}-{ix}", page.id), group, cx));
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

/// A computer's page head: its name (and what it runs), then its tabs.
fn computer_head(ix: usize, open: &'static str, cx: &mut Context<SettingsView>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let machine = &COMPUTERS[ix];
    let tabs = TABS.iter().map(|page| {
        let (id, chosen) = (page.id, page.id == open);
        let selector = format!("draft-tab-{id}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .px(space::S2)
            .pb(space::S2)
            .mb(px(-1.))
            .cursor_pointer()
            .text_ui(TypeSize::Small)
            .border_b_2()
            .when(chosen, |d| d.border_color(c.text).text_color(c.text).medium())
            .when(!chosen, |d| d.border_color(gpui::transparent_black()).text_color(c.text_muted).hover(|d| d.text_color(c.text)))
            .child(page.title)
            .on_click(cx.listener(move |this, _, _, cx| this.go(At::Computer(ix, id), cx)))
    });
    div()
        .pt(space::S8)
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(
            div().flex().items_baseline().gap(space::S2)
                .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(machine.name))
                .when(!machine.kind.is_empty(), |d| d.child(div().text_ui(TypeSize::Body).text_color(c.text_faint).child(format!("· {}", machine.kind)))),
        )
        .child(div().flex().flex_wrap().gap(space::S1).border_b_1().border_color(c.border).children(tabs))
        .into_any_element()
}

/// The mark on what's the same on all your computers.
fn shared_mark(cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .debug_selector(|| "draft-shared".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S1_5)
        .h(px(24.))
        .px(px(10.))
        .rounded(radius::PILL)
        .border_1()
        .border_color(c.border)
        .bg(c.card)
        .text_ui(TypeSize::Caption)
        .text_color(c.text_muted)
        .child(Icon::new(IconName::Globe).size(IconSize::Indicator).color(c.icon))
        .child("All your computers")
        .into_any_element()
}

/// A group: its label (and the shared mark), its words, then its rows in one card.
fn group_drawn(key: &str, group: &Group, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let heading = (!group.label.is_empty() || !group.words.is_empty()).then(|| {
        div()
            .pb(space::S2)
            .flex()
            .flex_col()
            .gap(space::S0_5)
            .child(
                div().flex().items_center().justify_between().gap(space::S3)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(group.label))
                    .when(group.shared, |d| d.child(shared_mark(cx))),
            )
            .when(!group.words.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(group.words)))
    });
    div().pt(space::S6).flex().flex_col().children(heading).child(card(key, group.rows.iter().collect(), cx)).into_any_element()
}

fn card(key: &str, rows: Vec<&Line>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let count = rows.len();
    div()
        .flex()
        .flex_col()
        .rounded(radius::POPOVER)
        .border_1()
        .border_color(c.border)
        .bg(c.card)
        .px(space::S5)
        .children(rows.into_iter().enumerate().map(|(ix, line)| row(&format!("{key}-{ix}"), line, ix + 1 == count, cx)))
        .into_any_element()
}

fn row(key: &str, line: &Line, last: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(space::S0_5)
        .when(!line.title.is_empty(), |d| d.child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(line.title)))
        .when(!line.detail.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line.detail)));
    let wide = matches!(line.control, Ctl::Area(_) | Ctl::Used(_));
    div()
        .py(space::S4)
        .when(!last, |d| d.border_b_1().border_color(c.border))
        .flex()
        .gap(space::S3)
        .when(wide, |d| d.flex_col().items_start())
        .when(!wide, |d| d.items_center())
        .when(!line.title.is_empty() || !line.detail.is_empty(), |d| d.child(words))
        .child(div().when(wide, |d| d.w_full()).flex_none().child(control(key, line.control, cx)))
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
fn used(parts: &'static [(&'static str, f32)], cx: &App) -> AnyElement {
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
