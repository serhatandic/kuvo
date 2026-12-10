//! Build-time inventory of the desktop's literal navigation and control labels.
//!
//! Parse Rust, not lines of text: multiline calls, comments, platform branches and escaped
//! labels occur throughout the app. The small topology table below describes which view hosts
//! each drawing module; settings tabs and sections come from their actual declarations.
//! Names supplied at runtime (computers, sessions, accounts, server-described labels) are not
//! guessed. Unresolved label expressions are counted separately, never presented as app words.

use proc_macro2::{Span, TokenStream, TokenTree};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use syn::{
    Expr, ExprCall, ExprMatch, ExprMethodCall, Item, Lit, Meta, Pat,
    spanned::Spanned,
    visit::{self, Visit},
};

const APP: &str = "gpui/kuvo/src";
const SETTINGS: &str = "box/crates/kuvo_services/src/settings";
/// The settings pages whose words are the box's alone, shared with the app's stand-in.
const PAGES: &str = "box/crates/kuvo_protocol/src/settings_pages";
const SYSTEMS: &[&str] = &["mac", "linux", "windows"];
const ACCOUNT_FACTS: &str = "box/crates/kuvo_work/src/queue/github/account_facts.rs";

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for file in fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
        let file = file.expect("source directory entry");
        let name = file.file_name();
        if name == "stand_in" || name == "stand_in.rs" || name == "bin" {
            continue;
        }
        let path = file.path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn parse(root: &Path, file: &str) -> syn::File {
    let source =
        fs::read_to_string(root.join(file)).unwrap_or_else(|error| panic!("{file}: {error}"));
    syn::parse_file(&source).unwrap_or_else(|error| panic!("Help map can't parse {file}: {error}"))
}

fn lit(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(syn::ExprLit {
            lit: Lit::Str(s), ..
        }) => Some(s.value()),
        Expr::Reference(r) => lit(&r.expr),
        Expr::Paren(p) => lit(&p.expr),
        Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "into" | "to_owned" | "to_string"
            ) =>
        {
            lit(&m.receiver)
        }
        Expr::Block(b) => b.block.stmts.last().and_then(|s| {
            if let syn::Stmt::Expr(e, None) = s {
                lit(e)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn array(expr: &Expr) -> Vec<&Expr> {
    match expr {
        Expr::Reference(r) => array(&r.expr),
        Expr::Array(a) => a.elems.iter().collect(),
        _ => Vec::new(),
    }
}

fn call_name(call: &ExprCall) -> String {
    if let Expr::Path(p) = &*call.func {
        p.path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::")
    } else {
        String::new()
    }
}

fn name_of(pat: &Pat) -> Option<String> {
    match pat {
        Pat::Lit(p) => {
            if let Lit::Str(s) = &p.lit {
                Some(s.value())
            } else {
                None
            }
        }
        Pat::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        Pat::TupleStruct(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        Pat::Struct(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        _ => None,
    }
}

fn matches_of<'a>(file: &'a syn::File, function: &str) -> Vec<(&'a Pat, &'a Expr)> {
    for item in &file.items {
        if let Item::Impl(i) = item {
            for member in &i.items {
                if let syn::ImplItem::Fn(f) = member
                    && f.sig.ident == function
                    && let Some(syn::Stmt::Expr(Expr::Match(m), _)) = f.block.stmts.last()
                {
                    return m.arms.iter().map(|a| (&a.pat, &*a.body)).collect();
                }
            }
        }
    }
    Vec::new()
}

#[derive(Default)]
struct Navigation {
    areas: BTreeMap<String, String>,
    market: BTreeMap<String, String>,
    topics: BTreeMap<String, String>,
    tabs: BTreeMap<String, String>,
    section_tab: BTreeMap<String, String>,
    shared: BTreeMap<String, String>,
    elsewhere: BTreeSet<String>,
    section_id: BTreeMap<String, String>,
    parent_labels: BTreeMap<String, String>,
}

impl Navigation {
    fn read(root: &Path) -> Self {
        let mut nav = Self::default();
        for (source, fun, dest) in [
            ("area.rs", "name", &mut nav.areas),
            ("marketplace.rs", "label", &mut nav.market),
        ] {
            let file = parse(root, &format!("{APP}/{source}"));
            for (pat, body) in matches_of(&file, fun) {
                if let (Some(id), Some(label)) = (name_of(pat), lit(body)) {
                    dest.insert(id, label);
                }
            }
        }
        let rows = parse(root, &format!("{APP}/settings/rows.rs"));
        for item in &rows.items {
            let Item::Const(c) = item else { continue };
            if c.ident != "YOURS" {
                continue;
            }
            for each in array(&c.expr) {
                let Expr::Call(call) = each else { continue };
                if let (Some(id), Some(title)) = (
                    call.args.first().and_then(lit),
                    call.args.iter().nth(1).and_then(lit),
                ) {
                    nav.topics.insert(id, title);
                }
            }
        }
        let layout = parse(root, &format!("{APP}/settings/layout.rs"));
        for item in &layout.items {
            let Item::Const(c) = item else { continue };
            for each in array(&c.expr) {
                match (c.ident.to_string().as_str(), each) {
                    ("TABS", Expr::Call(call)) => {
                        let Some(id) = call.args.first().and_then(lit) else {
                            continue;
                        };
                        let Some(title) = call.args.iter().nth(1).and_then(lit) else {
                            continue;
                        };
                        nav.tabs.insert(id.clone(), title);
                        if let Some(list) = call.args.iter().nth(3) {
                            for section in array(list).into_iter().filter_map(lit) {
                                nav.section_tab.insert(section, id.clone());
                            }
                        }
                    }
                    ("SHARED", Expr::Tuple(tuple)) => {
                        if let (Some(topic), Some(section)) = (
                            tuple.elems.first().and_then(lit),
                            tuple.elems.iter().nth(1).and_then(lit),
                        ) {
                            nav.shared.insert(section, topic);
                        }
                    }
                    ("ELSEWHERE", e) => {
                        if let Some(id) = lit(e) {
                            nav.elsewhere.insert(id);
                        }
                    }
                    _ => {}
                }
            }
        }
        let sections = parse(root, &format!("{SETTINGS}/mod.rs"));
        for (pat, body) in matches_of(&sections, "id") {
            if let (Some(variant), Some(id)) = (name_of(pat), lit(body)) {
                nav.section_id.insert(variant, id);
            }
        }
        // Each section's tab, as the box lists it (`kuvo_protocol::settings_pages::sections`).
        let described = parse(root, &format!("{PAGES}/sections.rs"));
        for item in &described.items {
            let Item::Const(c) = item else { continue };
            if c.ident != "SECTIONS" {
                continue;
            }
            for each in array(&c.expr) {
                let Expr::Struct(fields) = each else { continue };
                let field = |name: &str| fields.fields.iter().find(|f| matches!(&f.member, syn::Member::Named(n) if n == name)).map(|f| &f.expr);
                let tab = field("tab").and_then(|tab| match tab {
                    Expr::Call(some) => some.args.first().and_then(lit),
                    _ => None,
                });
                if let (Some(id), Some(tab)) = (field("id").and_then(lit), tab) {
                    nav.section_tab.insert(id, tab);
                }
            }
        }
        // The control IDs are stable selectors, independent of what users see. Descendants
        // take the label from the same button or tab declaration, not a second spelling.
        for (old, file, id) in [
            ("Add a Computer…", "computers.rs", "computers-add"),
            ("New Bot", "areas.rs", "new-bot"),
            ("New Item", "queue/page.rs", "queue-new"),
            ("New Group", "areas.rs", "new-group"),
            ("Session actions", "title_bar.rs", "session-more"),
        ] {
            let parsed = parse(root, &format!("{APP}/{file}"));
            let mut anchor = Anchor { id, label: None };
            anchor.visit_file(&parsed);
            nav.parent_labels.insert(
                old.into(),
                anchor
                    .label
                    .unwrap_or_else(|| panic!("Help parent {id} moved or disappeared")),
            );
        }
        let account_facts = parse(root, ACCOUNT_FACTS);
        let sign_in =
            account_facts
                .items
                .iter()
                .find_map(|item| {
                    if let Item::Const(c) = item
                        && c.ident == "SIGN_IN_WORDS"
                        && let Expr::Struct(words) = &*c.expr
                    {
                        return words.fields.iter().find_map(|field| {
                    if matches!(&field.member, syn::Member::Named(member) if member == "first") {
                        lit(&field.expr)
                    } else { None }
                });
                    }
                    None
                })
                .expect("Help sign-in button moved or disappeared");
        nav.parent_labels.insert("Sign In".into(), sign_in);
        // The current box advertises marketplace.integrations. That client branch
        // uses section_label's literal; the enum's "Apps" is the legacy label.
        let market = parse(root, &format!("{APP}/marketplace.rs"));
        for item in &market.items {
            if let Item::Impl(i) = item {
                for method in &i.items {
                    if let syn::ImplItem::Fn(f) = method
                        && f.sig.ident == "section_label"
                        && let Some(syn::Stmt::Expr(Expr::If(branch), _)) = f.block.stmts.last()
                        && let Some(syn::Stmt::Expr(e, _)) = branch.then_branch.stmts.last()
                        && let Some(label) = lit(e)
                    {
                        nav.market.insert("Apps".into(), label);
                    }
                }
            }
        }
        for (key, value) in &nav.market {
            nav.parent_labels.insert(key.clone(), value.clone());
        }
        let panel = parse(root, &format!("{APP}/panel/mod.rs"));
        for (pat, body) in matches_of(&panel, "named") {
            if let (Some(id), Some(label)) = (name_of(pat), lit(body)) {
                let key = match id.as_str() {
                    "New" => "New tab",
                    "SideChat" => "Side chat",
                    _ => &id,
                };
                nav.parent_labels.insert(key.to_owned(), label);
            }
        }
        assert!(
            !nav.areas.is_empty() && !nav.tabs.is_empty() && !nav.topics.is_empty(),
            "Help navigation declarations changed"
        );
        nav
    }

    fn area(&self, name: &str) -> String {
        self.areas
            .get(name)
            .unwrap_or_else(|| panic!("Unknown area: {name}"))
            .clone()
    }

    fn settings(&self, section: &str, yours: bool) -> Vec<String> {
        let mut path = vec!["Sidebar".into(), self.area("Settings")];
        if yours || self.shared.contains_key(section) {
            let topic = self.shared.get(section).map_or(section, String::as_str);
            if let Some(label) = self.topics.get(topic) {
                path.push(label.clone());
            }
        } else if self.elsewhere.contains(section) {
            return if section == "archived" {
                vec!["Sidebar".into(), self.area("Sessions")]
            } else {
                vec![
                    "Sidebar".into(),
                    self.area("Marketplace"),
                    self.market[if section == "skills" {
                        "Skills"
                    } else {
                        "Apps"
                    }]
                    .clone(),
                ]
            };
        } else {
            path.push("{computer}".into());
            let tab = self
                .section_tab
                .get(section)
                .map_or(section, String::as_str);
            path.push(self.tabs.get(tab).unwrap_or(&self.tabs["advanced"]).clone());
        }
        path
    }

    /// Drawing-module topology. These are view contexts, not invented button labels; placeholders
    /// name runtime-selected rows. More precise paths are attached below where one file draws
    /// several independent destinations.
    fn context(&self, source: &str, function: &str, section: Option<&str>) -> Vec<String> {
        if source == "box/crates/kuvo_engine/src/sessions.rs" {
            return vec![
                "Sidebar".into(),
                self.area("Sessions"),
                "{session}".into(),
                "Title bar".into(),
                self.parent_labels["Session actions"].clone(),
            ];
        }
        if source == "box/crates/kuvo_peers/src/manage.rs" {
            return vec![
                "Sidebar".into(),
                self.area("Computers"),
                "{computer}".into(),
            ];
        }
        if source == "box/crates/kuvo_agents/src/account_rows.rs" {
            let mut path = self.settings("accounts", false);
            path.extend(["{account}".into(), self.parent_labels["Sign In"].clone()]);
            return path;
        }
        if source == ACCOUNT_FACTS {
            let mut path = self.settings("accounts", false);
            path.push("{account}".into());
            return path;
        }
        if source == "box/crates/kuvo_setup/src/preferences.rs" {
            return self.settings("clock", false);
        }
        if source == "box/crates/kuvo_setup/src/actor/instructions.rs" {
            return self.settings("instructions", false);
        }
        if source.starts_with("box/crates/kuvo_services/src/marketplace/") {
            let section = match function {
                "app_card" => "Apps",
                "stage_preview" | "skill_get" | "create_form" | "preview_form"
                | "remove_action" => "Skills",
                "agent_options" | "add_agent_local" => "Agents",
                _ => section.unwrap_or("Apps"),
            };
            let mut path = vec![
                "Sidebar".into(),
                self.area("Marketplace"),
                self.market[section].clone(),
            ];
            if function == "app_card" {
                path.push("{app}".into());
            }
            if function == "skill_get" {
                path.push("{skill}".into());
            }
            return path;
        }
        if let Some(file) = source.strip_prefix(&format!("{PAGES}/")) {
            // (Named for its section, as the box's own pages are; the sections' list draws nothing.)
            let id = file.trim_end_matches(".rs");
            if id == "sections" || self.elsewhere.contains(id) {
                return Vec::new();
            }
            return self.settings(id, false);
        }
        if let Some(file) = source.strip_prefix(&format!("{SETTINGS}/")) {
            // A section the app draws elsewhere (`ELSEWHERE`) isn't drawn from the box's words with a
            // current box: its servers' page (and its sign-in) shows only for an older one, which
            // has no one Integrations list; skills and archived sessions are drawn by the app.
            let own = file.trim_end_matches(".rs").replace('_', "-");
            if self
                .elsewhere
                .iter()
                .any(|gone| own == *gone || own.starts_with(&format!("{gone}-")))
            {
                return Vec::new();
            }
            let id = if file == "pages.rs" {
                match function {
                    "git" => "git",
                    "browser" => "browser",
                    "conversations" => "conversations",
                    _ => section.unwrap_or(if function.is_empty() {
                        "git"
                    } else {
                        "advanced"
                    }),
                }
            } else {
                file.trim_end_matches(".rs")
            };
            return self.settings(&id.replace('_', "-"), false);
        }
        let file = source.strip_prefix(&format!("{APP}/")).unwrap_or(source);
        let sidebar = |name| vec!["Sidebar".into(), self.area(name)];
        let mut path = match file.split('/').next().unwrap_or("") {
            "area.rs" | "rail.rs" => vec!["Sidebar".into()],
            "app_menu.rs" => vec!["Menu bar".into()],
            "settings" => {
                if let Some(section) = section {
                    self.settings(section, function == "yours")
                } else if matches!(file, "settings/sign_in.rs") {
                    self.settings("accounts", false)
                } else if file == "settings/mod.rs" && function == "pointer" {
                    // (What a computer's Agents tab says is in Marketplace.)
                    self.settings("agents", false)
                } else if file == "settings/rows.rs"
                    && matches!(
                        function,
                        "updates" | "work_queue" | "shortcuts" | "accounts" | "models" | "usage"
                    )
                {
                    let (section, yours) = match function {
                        "work_queue" => ("agents", true),
                        "updates" | "shortcuts" => (function, true),
                        _ => (function, false),
                    };
                    self.settings(section, yours)
                } else {
                    sidebar("Settings")
                }
            }
            "computers.rs" | "computers_manage.rs" | "computers_joining.rs" | "fleet.rs" => {
                sidebar("Computers")
            }
            "bots" | "bot_face.rs" => sidebar("Bots"),
            "queue" => sidebar("Queue"),
            "library.rs" => sidebar("Library"),
            "marketplace.rs" => sidebar("Marketplace"),
            "insights.rs" => sidebar("Insights"),
            "sidebar.rs" | "create_project.rs" | "remove_project.rs" => sidebar("Sessions"),
            "groups" => sidebar("Bots"),
            "panel" | "terminal" | "browser_view" => vec!["Side panel".into()],
            "title_bar.rs" | "chrome.rs" => vec!["Title bar".into()],
            "first_run.rs" | "landing.rs" | "launch.rs" | "permissions" => vec!["Setup".into()],
            "help.rs" => vec!["Sidebar".into(), "Help".into()],
            "session_menu.rs" => vec![
                "Sidebar".into(),
                self.area("Sessions"),
                "{session}".into(),
                "Title bar".into(),
                self.parent_labels["Session actions"].clone(),
            ],
            "areas.rs" if function == "bots_rows" => sidebar("Bots"),
            "areas.rs" if function == "queue_rows" => sidebar("Queue"),
            "areas.rs" if function == "computer_rows" => sidebar("Computers"),
            "conversation.rs"
            | "conversation"
            | "composer"
            | "composer.rs"
            | "ask_card.rs"
            | "model_picker.rs"
            | "wakes.rs"
            | "activity_sections.rs" => vec!["Conversation".into()],
            _ => vec!["Kuvo".into()],
        };
        let extra: &[&str] = match (file, function) {
            ("computers.rs", "page_items" | "row" | "quiet_actions") => &["{computer}"],
            ("computers_manage.rs", "lead_sheet") => &["{computer}", "Make Main"],
            ("computers_manage.rs", "remove_sheet") => &["{computer}", "Unlink…"],
            ("computers_manage.rs", "remove_last_sheet") => &["{computer}", "Wipe…"],
            ("computers_manage.rs", "head") => &["{computer}"],
            ("computers.rs", "add_form" | "add_page" | "add_items") => &["Add a Computer…"],
            ("computers.rs", _) if section == Some("add") => &["Add a Computer…"],
            ("sidebar.rs", "project_menu") => &["Projects", "{project}", "Project actions"],
            ("sidebar.rs", "projects_menu") => &["Projects", "More actions"],
            ("bots/new.rs", _) => &["New Bot"],
            ("bots/page.rs", "empty") => &[],
            ("bots/page.rs", _) => &["{bot}"],
            (
                "bots/mod.rs",
                "bot_items" | "computer_row" | "personality_row" | "setting_rows" | "delete_row"
                | "elsewhere_items",
            ) => &["{bot}"],
            ("queue/item_page.rs", _) => &["{item}"],
            ("queue/page.rs", "item_sheet") => &["New Item"],
            ("queue/page.rs", "item_menu") => &["{item}", "Item actions"],
            ("panel/new_tab.rs", _) => &["New tab"],
            ("panel/changes.rs", _) => &["Changes"],
            ("panel/branches.rs", _) => &["Changes", "Branches"],
            ("panel/files.rs", _) => &["Files"],
            ("panel/file.rs" | "panel/file_preview.rs", _) => &["Files", "{file}"],
            ("panel/side_chat.rs", _) => &["Side chat"],
            ("panel/subagents.rs", _) => &["Subagents"],
            ("panel/process.rs", _) => &["Process"],
            ("browser_view/element.rs" | "browser_view/mod.rs", _) => &["Browser"],
            ("terminal/element.rs" | "terminal/mod.rs", _) => &["Terminal"],
            ("settings/sign_in.rs", _) => &["{account}", "Sign In"],
            ("marketplace.rs", "app_sheet") => &["Apps", "{app}"],
            // (Add Integration's own words, where the box doesn't give them.)
            ("marketplace.rs", "default") => &["Apps"],
            ("marketplace.rs", "agent_sheet") => &["Agents", "{agent}"],
            ("marketplace.rs", "skill_sheet" | "preview_sheet") => &["Skills", "{skill}"],
            _ => &[],
        };
        path.extend(extra.iter().map(|s| {
            self.parent_labels
                .get(*s)
                .cloned()
                .unwrap_or_else(|| (*s).into())
        }));
        path
    }
}

#[derive(Default)]
struct Map {
    entries: Vec<Value>,
    dynamic: BTreeSet<String>,
}

struct Scanner<'a> {
    nav: &'a Navigation,
    map: &'a mut Map,
    source: &'a str,
    function: String,
    section: Option<String>,
    menu: String,
    platforms: Vec<&'static str>,
}

impl Scanner<'_> {
    fn source(&self, span: Span) -> String {
        format!("{}:{}", self.source, span.start().line)
    }

    fn emit_at(
        &mut self,
        mut path: Vec<String>,
        label: String,
        kind: &str,
        span: Span,
        platforms: &[&str],
        keywords: Vec<String>,
    ) {
        // (No path: a view a current box never shows.)
        if path.is_empty()
            || label.trim().is_empty()
            || !label.chars().any(char::is_alphabetic)
            || label.chars().count() > 96
            || platforms.is_empty()
        {
            return;
        }
        if path.last() != Some(&label) {
            path.push(label.clone());
        }
        let place = self.source(span);
        self.map.entries.push(json!({"path":path,"label":label,"source":place,"scope":self.function,"kind":kind,"platforms":platforms,"keywords":keywords}));
    }

    fn path(&self) -> Vec<String> {
        if self.source.ends_with("/app_menu.rs") && self.function == "menus_for" {
            return vec!["Menu bar".into(), self.menu.clone()];
        }
        if self.source.ends_with("/app_menu.rs") && self.function == "title_bar_items" {
            return vec!["Title bar".into(), "App menu".into()];
        }
        self.nav
            .context(self.source, &self.function, self.section.as_deref())
    }

    fn emit(&mut self, label: String, kind: &str, span: Span) {
        let mut platforms = self.platforms.clone();
        let mut keywords =
            if self.source.ends_with("/marketplace.rs") && self.function == "section_label" {
                vec!["apps".into(), "connected apps".into()]
            } else {
                Vec::new()
            };
        // Search words describe an action without changing the literal UI label.
        if label.starts_with("New ") {
            keywords.push("create".into());
        }
        // Add Integration is where an MCP server is added, by its link or its command.
        if label == "Add Integration" {
            keywords.push("mcp server custom tools api key token header".into());
        }
        if self.source.ends_with("/settings/new_sessions.rs") {
            keywords.push("new sessions start default".into());
        }
        // These tiles are the tools under Open on the New tab page, rather than
        // the already-open tool's tab name.
        if self.source.ends_with("/panel/new_tab.rs") && self.function == "tiles" {
            keywords.push("open".into());
        }
        // An account row's own actions (Sign In, Sign In Again…) are a coding agent's account,
        // as people ask for them; their labels alone say only "Sign In".
        if self.source == ACCOUNT_FACTS && kind == "control" {
            keywords.push("coding agent".into());
        }
        if self.source.ends_with("/kuvo_peers/src/manage.rs")
            && self.function == "actions"
            && matches!(label.as_str(), "Unlink…" | "Remove…")
        {
            keywords.push("remove computer from setup".into());
        }
        // Some labels are platform-specific facts supplied at runtime rather than cfg branches.
        if label == "Show in Finder" || label == "Open System Settings" {
            platforms.retain(|s| *s == "mac");
        }
        let path = self.path();
        if self.source.ends_with("/computers_manage.rs") && self.function == "remove_sheet" {
            // Older setup formats offer Remove… rather than Unlink… for the same sheet.
            let mut legacy = path.clone();
            *legacy.last_mut().expect("remove sheet parent") = "Remove…".into();
            self.emit_at(legacy, label.clone(), kind, span, &platforms, keywords.clone());
        }
        self.emit_at(path, label, kind, span, &platforms, keywords);
    }

    fn choices(&mut self, expr: &Expr, kind: &str) {
        if let Some(label) = lit(expr) {
            self.emit(label, kind, expr.span());
            return;
        }
        match expr {
            Expr::If(i) => {
                let saved = self.platforms.clone();
                if let Some(cfg) = cfg_condition(&i.cond) {
                    self.platforms.retain(|s| permitted(&cfg, s) != Some(false));
                }
                if let Some(syn::Stmt::Expr(e, None)) = i.then_branch.stmts.last() {
                    self.choices(e, kind);
                }
                self.platforms = saved.clone();
                if let Some((_, other)) = &i.else_branch {
                    if let Some(cfg) = cfg_condition(&i.cond) {
                        self.platforms.retain(|s| permitted(&cfg, s) != Some(true));
                    }
                    self.choices(other, kind);
                }
                self.platforms = saved;
            }
            Expr::Match(m) => {
                for arm in &m.arms {
                    self.choices(&arm.body, kind);
                }
            }
            _ => {
                if kind != "text" {
                    self.map
                        .dynamic
                        .insert(format!("{} ({kind})", self.source(expr.span())));
                }
            }
        }
    }

    fn with_attrs(&mut self, attrs: &[syn::Attribute], run: impl FnOnce(&mut Self)) {
        let saved = self.platforms.clone();
        for attr in attrs {
            if attr.path().is_ident("cfg")
                && let Ok(meta) = attr.parse_args::<Meta>()
            {
                self.platforms
                    .retain(|s| permitted(&meta, s) != Some(false));
            }
        }
        if !self.platforms.is_empty() {
            run(self);
        }
        self.platforms = saved;
    }

    fn function(&mut self, name: String, attrs: &[syn::Attribute], body: &syn::Block) {
        let old = std::mem::replace(&mut self.function, name);
        let platforms = self.platforms.clone();
        if self.source.ends_with("/app_menu.rs") {
            if self.function == "menus_for" {
                self.platforms.retain(|s| *s != "windows");
                self.menu = "Kuvo".into();
            }
            if self.function == "title_bar_items" {
                self.platforms.retain(|s| *s == "windows");
            }
        }
        self.with_attrs(attrs, |this| this.visit_block(body));
        self.platforms = platforms;
        self.function = old;
    }

    /// Box-authored settings pages are JSON objects embedded in Rust macros. Walk token groups,
    /// taking only literal control/title fields, never values, placeholders, descriptions or secrets.
    fn macro_exprs(&mut self, tokens: TokenStream) {
        use syn::parse::Parser as _;
        if let Ok(expressions) =
            syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated.parse2(tokens)
        {
            for expression in expressions {
                self.visit_expr(&expression);
            }
        }
    }

    fn json_labels(&mut self, tokens: TokenStream) {
        let parts: Vec<_> = tokens.into_iter().collect();
        let old_section = self.section.clone();
        let mut id = None;
        // Find an immediate object ID. Distinguish Marketplace's two branches of
        // catalog_view, and the session menu's actions from their confirmations.
        for triple in parts.windows(3) {
            if let [
                TokenTree::Literal(key),
                TokenTree::Punct(colon),
                TokenTree::Literal(value),
            ] = triple
                && key.to_string() == "\"id\""
                && colon.as_char() == ':'
            {
                id = syn::parse_str::<syn::LitStr>(&value.to_string())
                    .ok()
                    .map(|s| s.value());
                break;
            }
        }
        let marketplace = self.source.contains("/marketplace/");
        if marketplace && self.function == "catalog_view" {
            if let Some(id) = id.as_deref() {
                match id {
                    "preview" | "create" | "restore" | "place" => {
                        self.section = Some("Skills".into())
                    }
                    "custom" | "input" => self.section = Some("Apps".into()),
                    _ => {}
                }
            }
            // Skills' own Recently Deleted and Other Places, which name no id of their own.
            if parts.iter().any(|part| {
                matches!(part, TokenTree::Literal(key) if matches!(key.to_string().as_str(), "\"places\"" | "\"deleted\""))
            }) {
                self.section = Some("Skills".into());
            }
        }
        for (i, part) in parts.iter().enumerate() {
            if let TokenTree::Group(group) = part {
                self.json_labels(group.stream());
            }
            let TokenTree::Literal(key) = part else {
                continue;
            };
            let Ok(key) = syn::parse_str::<syn::LitStr>(&key.to_string()) else {
                continue;
            };
            let kind = match key.value().as_str() {
                "title" | "label" => "control",
                "submit" | "button" | "choose" | "clear" => "button",
                _ => continue,
            };
            if !matches!(parts.get(i+1), Some(TokenTree::Punct(p)) if p.as_char()==':') {
                continue;
            }
            if let Some(TokenTree::Literal(label)) = parts.get(i + 2)
                && let Ok(s) = syn::parse_str::<syn::LitStr>(&label.to_string())
            {
                let mut label = s.value();
                if self.source.ends_with("/kuvo_engine/src/sessions.rs") && kind == "control" {
                    if matches!(id.as_deref(), Some("rename" | "delete")) {
                        label.push('…');
                    }
                    if id.is_none() || key.value() != "label" {
                        continue;
                    }
                }
                if self.source.ends_with("/kuvo_peers/src/manage.rs") && key.value() == "label" {
                    // Nested confirmation labels are not page controls.
                    if self.function == "actions" && id.is_none() {
                        continue;
                    }
                    if matches!(id.as_deref(), Some("rename" | "remove")) {
                        label.push('…');
                    }
                }
                self.emit(label, kind, part.span());
            } else if matches!(parts.get(i+2), Some(TokenTree::Ident(ident)) if ident == "if") {
                // JSON's value in an if expression ends at the next top-level comma.
                // Parsing it as Rust preserves both literal alternative labels.
                let end = parts[i + 2..]
                    .iter()
                    .position(|token| matches!(token, TokenTree::Punct(p) if p.as_char() == ','))
                    .map_or(parts.len(), |n| i + 2 + n);
                if let Ok(expr) = syn::parse2::<Expr>(parts[i + 2..end].iter().cloned().collect()) {
                    self.choices(&expr, kind);
                } else {
                    self.map
                        .dynamic
                        .insert(format!("{} ({kind})", self.source(part.span())));
                }
            } else {
                self.map
                    .dynamic
                    .insert(format!("{} ({kind})", self.source(part.span())));
            }
        }
        self.section = old_section;
    }
}

/// Whether a condition holds only where the app's updates come by themselves (`facts.automatic`), or only
/// where they don't.
fn automatic(condition: &Expr) -> Option<bool> {
    match condition {
        Expr::Binary(both) if matches!(both.op, syn::BinOp::And(_)) => automatic(&both.left).or_else(|| automatic(&both.right)),
        Expr::Unary(not) if matches!(not.op, syn::UnOp::Not(_)) => automatic(&not.expr).map(|automatic| !automatic),
        Expr::Field(field) if matches!(&field.member, syn::Member::Named(name) if name == "automatic") => Some(true),
        _ => None,
    }
}
/// Which of an `if`'s branches a current box can show in Marketplace (then, else), where its
/// condition is whether the box lists integrations as one (`chips`, `integrations()`) or has Your
/// Servers open (`servers_open()`, only for an older one). Another part joined by `&&` leaves the
/// else branch for the rest.
fn current_box(condition: &Expr) -> Option<(bool, bool)> {
    fn newer(e: &Expr) -> Option<bool> {
        match e {
            Expr::Unary(not) if matches!(not.op, syn::UnOp::Not(_)) => newer(&not.expr).map(|b| !b),
            Expr::Paren(p) => newer(&p.expr),
            Expr::Let(l) => newer(&l.expr),
            Expr::Path(p) if p.path.is_ident("chips") => Some(true),
            Expr::MethodCall(m) => match m.method.to_string().as_str() {
                "integrations" => Some(true),
                "servers_open" => Some(false),
                _ => m
                    .args
                    .iter()
                    .find_map(|arg| match arg {
                        Expr::Closure(c) => newer(&c.body),
                        other => newer(other),
                    })
                    .or_else(|| newer(&m.receiver)),
            },
            _ => None,
        }
    }
    match condition {
        Expr::Binary(both) if matches!(both.op, syn::BinOp::And(_)) => {
            newer(&both.left).or_else(|| newer(&both.right)).map(|then| (then, true))
        }
        other => newer(other).map(|then| (then, !then)),
    }
}

fn cfg_condition(e: &Expr) -> Option<Meta> {
    let Expr::Macro(m) = e else { return None };
    if !m.mac.path.is_ident("cfg") {
        return None;
    }
    syn::parse2(m.mac.tokens.clone()).ok()
}

/// Find the user-facing label at a stable drawing selector.
struct Anchor<'a> {
    id: &'a str,
    label: Option<String>,
}
impl<'ast> Visit<'ast> for Anchor<'_> {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if call.args.first().and_then(lit).as_deref() == Some(self.id) {
            let index = match call_name(call).as_str() {
                "Button::new" => 1,
                "Button::icon_only" => 2,
                _ => usize::MAX,
            };
            if let Some(label) = call.args.iter().nth(index).and_then(lit) {
                self.label = Some(label);
            }
        }
        visit::visit_expr_call(self, call);
    }
}

fn permitted(meta: &Meta, system: &str) -> Option<bool> {
    use syn::parse::Parser as _;
    match meta {
        Meta::Path(p) => match p.get_ident()?.to_string().as_str() {
            "test" => Some(false),
            "windows" => Some(system == "windows"),
            "unix" => Some(system != "windows"),
            _ => None,
        },
        Meta::NameValue(v) if v.path.is_ident("target_os") => {
            Some(lit(&v.value)? == if system == "mac" { "macos" } else { system })
        }
        Meta::List(list) => {
            let args = syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated
                .parse2(list.tokens.clone())
                .ok()?;
            let all: Vec<_> = args.iter().map(|arg| permitted(arg, system)).collect();
            if list.path.is_ident("not") {
                all.first().copied().flatten().map(|b| !b)
            } else if list.path.is_ident("all") {
                if all.contains(&Some(false)) {
                    Some(false)
                } else if all.iter().all(Option::is_some) {
                    Some(true)
                } else {
                    None
                }
            } else if list.path.is_ident("any") {
                if all.contains(&Some(true)) {
                    Some(true)
                } else if all.iter().all(Option::is_some) {
                    Some(false)
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    fn visit_item_impl(&mut self, node: &'ast syn::ItemImpl) {
        self.with_attrs(&node.attrs, |this| visit::visit_item_impl(this, node));
    }
    fn visit_item_const(&mut self, node: &'ast syn::ItemConst) {
        self.with_attrs(&node.attrs, |this| visit::visit_item_const(this, node));
    }
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        self.with_attrs(&node.attrs, |this| visit::visit_item_mod(this, node));
    }
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        self.function(node.sig.ident.to_string(), &node.attrs, &node.block);
    }
    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        self.function(node.sig.ident.to_string(), &node.attrs, &node.block);
    }
    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        // What's chosen about the app's updates is Sparkle's, on a Mac; elsewhere they come with the
        // computer's own Kuvo (`automatic`), and only the page says so, not the menu.
        let in_menu = self.source.ends_with("/app_menu.rs")
            && matches!(self.function.as_str(), "menus_for" | "title_bar_items")
            && matches!(&*node.cond, Expr::Path(path) if path.path.is_ident("updates"));
        let automatic = if in_menu {
            Some(false)
        } else if self.source.ends_with("/settings/rows.rs") && self.function == "updates" {
            automatic(&node.cond)
        } else {
            None
        };
        if let Some(automatic) = automatic {
            let old = self.platforms.clone();
            self.platforms.retain(|system| (*system == "mac") != automatic);
            self.visit_block(&node.then_branch);
            self.platforms = old;
            if let Some((_, other)) = &node.else_branch {
                self.visit_expr(other);
            }
            return;
        }
        if self.source.ends_with("/marketplace.rs")
            && self.function == "section_label"
            && let Some(syn::Stmt::Expr(e, _)) = node.then_branch.stmts.last()
            && let Some(label) = lit(e)
        {
            self.emit(label, "section", e.span());
        }
        // Marketplace drawn for an older box (no one Integrations list: Your Servers, its own
        // header) is out of the map: every computer runs its own current Kuvo.
        if self.source.ends_with("/marketplace.rs")
            && let Some((then, otherwise)) = current_box(&node.cond)
        {
            if then {
                self.visit_block(&node.then_branch);
            }
            if otherwise && let Some((_, other)) = &node.else_branch {
                self.visit_expr(other);
            }
            return;
        }
        if let Some(cfg) = cfg_condition(&node.cond) {
            let old = self.platforms.clone();
            self.platforms.retain(|s| permitted(&cfg, s) != Some(false));
            self.visit_block(&node.then_branch);
            self.platforms = old.clone();
            if let Some((_, other)) = &node.else_branch {
                self.platforms.retain(|s| permitted(&cfg, s) != Some(true));
                self.visit_expr(other);
            }
            self.platforms = old;
        } else {
            visit::visit_expr_if(self, node);
        }
    }
    fn visit_expr_match(&mut self, node: &'ast ExprMatch) {
        let by_section = self.source.ends_with("/settings/rows.rs")
            && matches!(self.function.as_str(), "yours" | "page")
            && matches!(&*node.expr, Expr::Path(p) if p.path.is_ident("section"));
        let by_area = self.source.ends_with("/area.rs") && self.function == "name";
        let by_market = self.source.ends_with("/marketplace.rs") && self.function == "label";
        let by_panel = self.source.ends_with("/panel/mod.rs") && self.function == "named";
        let by_description =
            self.source.ends_with("/settings/pages.rs") && self.function == "description";
        for arm in &node.arms {
            let previous = self.section.clone();
            if by_section {
                self.section = name_of(&arm.pat);
            }
            if self.source.ends_with("/computers.rs") && self.function == "item" {
                if let Pat::Struct(p) = &arm.pat
                    && p.path.segments.last().is_some_and(|s| s.ident == "AddFoot")
                {
                    self.section = Some("add".into());
                }
            }
            if by_area || by_market || by_panel {
                if let Some(label) = lit(&arm.body) {
                    if !(by_market && name_of(&arm.pat).as_deref() == Some("Apps")) {
                        self.emit(label, "page", arm.body.span());
                    }
                }
            }
            if by_description
                && let Some(variant) = name_of(&arm.pat)
                && let Some(id) = self.nav.section_id.get(&variant)
                && let Expr::Tuple(tuple) = &*arm.body
                && let Some(title) = tuple.elems.first().and_then(lit)
            {
                let path = self.nav.settings(id, false);
                let keywords = tuple
                    .elems
                    .iter()
                    .nth(4)
                    .map(|a| array(a).into_iter().filter_map(lit).collect())
                    .unwrap_or_default();
                let platforms = self.platforms.clone();
                if !self.nav.elsewhere.contains(id) {
                    self.emit_at(
                        path,
                        title,
                        "section",
                        arm.body.span(),
                        &platforms,
                        keywords,
                    );
                }
            }
            self.with_attrs(&arm.attrs, |this| this.visit_expr(&arm.body));
            self.section = previous;
        }
    }
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        let name = call_name(call);
        let (index, kind) = match name.as_str() {
            "Button::new" | "NavRow::new" | "SectionHeader::new" | "Row::new"
            | "TextField::new" | "kind" => (1, "control"),
            "Button::icon_only" => (2, "tooltip"),
            "MenuEntry::new"
            | "MenuItem::action"
            | "MenuItem::os_action"
            | "MenuItem::os_submenu" => (0, "menu item"),
            "Tooltip::new" | "kuvo_ui::menu::Tooltip::new" => (0, "tooltip"),
            "Push::new" => (0, "button"),
            "Item::Title" | "Item::Group" | "Block::Title" | "Block::Group" | "label" => {
                (0, "heading")
            }
            "Self::heading" | "heading" => (0, "heading"),
            "option" if self.source.ends_with("/computers_manage.rs") => (3, "choice"),
            "listed" | "tab" => {
                if self.source.ends_with("/settings/rows.rs")
                    || self.source.ends_with("/settings/layout.rs")
                {
                    if let (Some(id), Some(title)) = (
                        call.args.first().and_then(lit),
                        call.args.iter().nth(1).and_then(lit),
                    ) {
                        let path = if name == "tab" {
                            self.nav.settings(&id, false)
                        } else {
                            self.nav.settings(&id, self.nav.topics.contains_key(&id))
                        };
                        let keywords = call
                            .args
                            .iter()
                            .nth(4)
                            .and_then(lit)
                            .map(|s| vec![s])
                            .unwrap_or_default();
                        self.emit_at(
                            path,
                            title,
                            if name == "tab" { "tab" } else { "section" },
                            call.span(),
                            &self.platforms.clone(),
                            keywords,
                        );
                    }
                }
                (usize::MAX, "")
            }
            "Menu::new"
                if self.source.ends_with("/app_menu.rs") && self.function == "menus_for" =>
            {
                if let Some(label) = call.args.first().and_then(lit) {
                    self.menu = label;
                    self.emit(self.menu.clone(), "menu", call.span());
                }
                (usize::MAX, "")
            }
            "oauth" if self.source.ends_with("/account_rows.rs") => (1, "button"),
            "key" if self.source.ends_with("/account_rows.rs") => (0, "button"),
            "Some"
                if self.source.ends_with("/app_menu.rs") && self.function == "title_bar_items" =>
            {
                if let Some(Expr::Tuple(tuple)) = call.args.first()
                    && let Some(text) = tuple.elems.first().and_then(lit)
                {
                    self.emit(text, "menu item", tuple.span());
                }
                (usize::MAX, "")
            }
            _ => (usize::MAX, ""),
        };
        if let Some(label) = call.args.iter().nth(index) {
            self.choices(label, kind);
        }
        visit::visit_expr_call(self, call);
    }
    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let name = call.method.to_string();
        if name == "when" || name == "when_else" {
            if let Some(cfg) = call.args.first().and_then(cfg_condition) {
                let saved = self.platforms.clone();
                self.visit_expr(&call.receiver);
                for (index, expr) in call.args.iter().skip(1).enumerate() {
                    self.platforms = saved.clone();
                    self.platforms
                        .retain(|system| permitted(&cfg, system) != Some(index != 0));
                    self.visit_expr(expr);
                }
                self.platforms = saved;
                return;
            }
        }
        let kind = match name.as_str() {
            "tooltip" => Some("tooltip"),
            "child" => Some("text"),
            "sheet_foot" => Some("button"),
            "placeholder" => Some("field"),
            "label" => Some("control"),
            _ => None,
        };
        // The shared Modal is the first argument of the computers' sheet footer.
        let index = usize::from(name == "sheet_foot");
        if let Some(kind) = kind
            && let Some(label) = call.args.iter().nth(index)
        {
            // A child may be an entire element, not a label.
            if kind != "text" || lit(label).is_some() {
                self.choices(label, kind);
            }
        }
        visit::visit_expr_method_call(self, call);
    }
    fn visit_local(&mut self, node: &'ast syn::Local) {
        // The remove button's exact label is conditional on the setup format
        // in the computer's route. The view adds the ellipsis for its sheet.
        if self.source.ends_with("/kuvo_peers/src/manage.rs")
            && self.function == "actions"
            && matches!(&node.pat, Pat::Ident(i) if i.ident == "label")
            && let Some(init) = &node.init
            && let Expr::If(branch) = &*init.expr
        {
            for expr in
                std::iter::once(branch.then_branch.stmts.last().and_then(|stmt| match stmt {
                    syn::Stmt::Expr(e, _) => Some(e),
                    _ => None,
                }))
                .chain(std::iter::once(
                    branch.else_branch.as_ref().map(|(_, expr)| &**expr),
                ))
                .flatten()
            {
                if let Some(label) = lit(expr) {
                    self.emit(format!("{label}…"), "button", expr.span());
                }
            }
        }
        visit::visit_local(self, node);
    }
    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
        for field in &node.fields {
            if let syn::Member::Named(name) = &field.member
                && (matches!(name.to_string().as_str(), "label" | "title")
                    || self.source == ACCOUNT_FACTS
                        && node.path.is_ident("Words")
                        && matches!(name.to_string().as_str(), "first" | "again" | "another"))
                && let Some(label) = lit(&field.expr)
            {
                self.emit(label, "control", field.expr.span());
            }
        }
        visit::visit_expr_struct(self, node);
    }
    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if self.source == ACCOUNT_FACTS
            && self.function == "state"
            && node.path.is_ident("format")
            && let Ok(text) = syn::parse2::<syn::LitStr>(node.tokens.clone())
            && text.value().starts_with("Sign In to ")
        {
            // Sheet title template. The account name is selected, never guessed.
            let mut path = self.path();
            path.push(self.nav.parent_labels["Sign In"].clone());
            self.emit_at(
                path,
                text.value(),
                "heading",
                text.span(),
                &self.platforms.clone(),
                Vec::new(),
            );
        }
        let view = self.source.starts_with(SETTINGS)
            || self.source.starts_with(PAGES)
            || self.source.ends_with("/marketplace/routes.rs")
                && matches!(
                    self.function.as_str(),
                    "app_card"
                        | "catalog_view"
                        | "stage_preview"
                        | "skill_get"
                        | "create_form"
                        | "preview_form"
                        | "remove_action"
                        | "agent_options"
                )
            || self.source.ends_with("/kuvo_engine/src/sessions.rs") && self.function == "register"
            || self.source.ends_with("/kuvo_peers/src/manage.rs")
                && matches!(self.function.as_str(), "actions" | "over_ssh")
            || self.source.ends_with("/kuvo_setup/src/preferences.rs") && self.function == "clock"
            || self
                .source
                .ends_with("/kuvo_setup/src/actor/instructions.rs")
                && self.function == "page";
        if view && node.path.is_ident("json") {
            self.json_labels(node.tokens.clone());
        } else if node.path.is_ident("vec") {
            self.macro_exprs(node.tokens.clone());
        }
    }
}

pub fn generate(root: &Path, version: &str) -> Value {
    let nav = Navigation::read(root);
    let mut paths = Vec::new();
    files(&root.join(APP), &mut paths);
    files(&root.join(SETTINGS), &mut paths);
    files(&root.join(PAGES), &mut paths);
    paths.extend(
        [
            "box/crates/kuvo_services/src/marketplace/routes.rs",
            "box/crates/kuvo_engine/src/sessions.rs",
            "box/crates/kuvo_peers/src/manage.rs",
            "box/crates/kuvo_agents/src/account_rows.rs",
            ACCOUNT_FACTS,
            "box/crates/kuvo_setup/src/preferences.rs",
            "box/crates/kuvo_setup/src/actor/instructions.rs",
        ]
        .map(|source| root.join(source)),
    );
    paths.sort();
    let mut map = Map::default();
    for path in paths {
        let source = path
            .strip_prefix(root)
            .expect("repository source")
            .to_str()
            .expect("UTF-8 path")
            .replace('\\', "/");
        let parsed = parse(root, &source);
        let mut platforms = SYSTEMS.to_vec();
        if source.starts_with(APP) {
            // A file module's cfg commonly lives on its declaration in mod.rs,
            // not at the top of the child file.
            if let Some(parent) = path.parent() {
                let declaration = parent.join("mod.rs");
                if path != declaration && declaration.is_file() {
                    let relative = declaration
                        .strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace('\\', "/");
                    let parent = parse(root, &relative);
                    let module_name = path.file_stem().unwrap().to_str().unwrap();
                    for item in &parent.items {
                        if let Item::Mod(m) = item
                            && m.ident == module_name
                        {
                            for attr in &m.attrs {
                                if attr.path().is_ident("cfg")
                                    && let Ok(cfg) = attr.parse_args::<Meta>()
                                {
                                    platforms
                                        .retain(|system| permitted(&cfg, system) != Some(false));
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut scanner = Scanner {
            nav: &nav,
            map: &mut map,
            source: &source,
            function: String::new(),
            section: None,
            menu: String::new(),
            platforms,
        };
        scanner.with_attrs(&parsed.attrs, |scan| scan.visit_file(&parsed));
    }
    // A label may have many render states. Keep actionable entries before generic text, and
    // combine only identical paths, availability and source scopes.
    map.entries.sort_by_key(|e| {
        (
            !matches!(
                e["kind"].as_str(),
                Some("page" | "section" | "tab" | "menu item" | "button" | "control")
            ),
            e["path"].to_string(),
            e["platforms"].to_string(),
            e["source"].to_string(),
        )
    });
    let mut seen = BTreeSet::new();
    map.entries
        .retain(|e| seen.insert((e["path"].to_string(), e["platforms"].to_string())));
    // Report the uncertainty rather than presenting an inventory as exhaustive.
    // Runtime availability (a sign-in, feature, permission, selected row) is not
    // implied by a label being compiled for a platform.
    let result = json!({"schemaVersion":1,"version":version,"entries":map.entries,"unresolvedLabelSites":map.dynamic.len()});
    validate(root, &result);
    result
}

fn validate(root: &Path, map: &Value) {
    let questions: Value = serde_json::from_str(
        &fs::read_to_string(root.join("box/help/questions.json")).expect("help questions"),
    )
    .expect("help questions JSON");
    let entries = map["entries"].as_array().expect("help map entries");
    let mut failures = Vec::new();
    for fixture in questions.as_array().expect("questions array") {
        let expected: BTreeSet<_> = fixture["platforms"]
            .as_array()
            .expect("question platforms")
            .iter()
            .map(|p| p.as_str().expect("platform name"))
            .collect();
        let actual: BTreeSet<_> = entries
            .iter()
            .filter(|e| e["path"] == fixture["path"])
            .flat_map(|e| e["platforms"].as_array().expect("entry platforms"))
            .map(|p| p.as_str().expect("platform name"))
            .collect();
        if actual != expected {
            failures.push(format!(
                "Help path went stale for {}: expected {} on {:?}, found {:?}",
                fixture["question"], fixture["path"], expected, actual
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
