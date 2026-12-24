//! Vault is one topic on the window's computer. All controls use the actions,
//! forms and revisions supplied by that computer, including access changes.
use super::*;
use kuvo_box::settings_pages::Row as Description;
use rows::{Layout, Leading, MenuPick, Push, Step, Style};

fn card(mut rows: Vec<Row>) -> Block {
    if let Some(first) = rows.first_mut() {
        first.apart = true;
    }
    Block::Group(String::new(), String::new(), rows)
}

impl SettingsView {
    // Browser keeps ownership of these settings on both generations of computer.
    pub(super) fn browser_blocks(&self, page: &Page) -> Vec<Block> {
        let mut page = page.clone();
        let vault = self.section() == "vault";
        for group in &mut page.groups {
            group
                .rows
                .retain(|r| matches!(r.id.as_str(), "offers" | "never") == vault);
            if vault {
                group.title = None;
                for row in &mut group.rows {
                    if row.id == "never" {
                        row.folded = true;
                        row.title = match row.items.len() {
                            1 => "1 site never asks".into(),
                            n => format!("{n} sites never ask"),
                        };
                        row.line = None;
                    }
                }
                group
                    .rows
                    .retain(|r| r.id != "never" || !r.items.is_empty());
            }
        }
        page.groups.retain(|g| !g.rows.is_empty());
        described::blocks(&page, &self.drawing("browser"))
    }

    pub(super) fn vault_blocks(&self, page: &Page) -> Vec<Block> {
        let drawing = self.drawing("vault");
        let Some(items) = page.row("items") else {
            return described::blocks(page, &drawing);
        };
        // A pre-menu computer can describe separate sign-in and SSH shelves.
        // Keep its actions reachable through the common section renderer.
        if items.add.as_ref().is_none_or(|add| add.menu.is_empty()) && items.empty_actions.is_empty() {
            let mut blocks = described::blocks(page, &drawing);
            if let Some(said) = self
                .old_sign_ins
                .as_ref()
                .filter(|_| self.old_sign_ins_here())
            {
                blocks.insert(0, old_sign_ins::block(said));
            }
            return blocks;
        }
        if let Some(item) = items
            .items
            .iter()
            .find(|item| self.expanded.contains(&described::key(&item.id)))
        {
            return self.vault_item(page, item);
        }
        // New snapshots arrive already grouped. Only older descriptions
        // need adapting before the common renderer builds their lists.
        let mut view = std::borrow::Cow::Borrowed(page);
        if page.rows().any(|r| {
            !r.filters.is_empty()
                || r.id == "integration-tokens"
                || (r.id == "activity" && !r.folded)
        }) {
            for group in &mut view.to_mut().groups {
                if group.id != "asks" {
                    group.title = None;
                }
                for row in &mut group.rows {
                    if row.id == "items" {
                        row.filters.clear();
                    }
                    if row.id == "activity" {
                        row.folded = true;
                    }
                }
                group.rows.retain(|r| {
                    !matches!(r.id.as_str(), "pause" | "export" | "integration-tokens")
                });
            }
            view.to_mut().groups.retain(|g| !g.rows.is_empty());
        }
        let mut blocks = described::blocks(&view, &drawing);
        let mut heading = Row::new("row-items-heading", "Vault", "", Control::Steps(vec![]));
        heading.layout = Layout::Heading;
        let mut more = vec![];
        for block in &mut blocks {
            let Block::Group(label, _, rows) = block else {
                continue;
            };
            rows.retain(|row| !matches!(row.key.as_str(), "row-pause" | "row-export"));
            if !rows
                .iter()
                .any(|r| r.key.starts_with("row-ask-") || r.key.starts_with("row-paused-"))
            {
                label.clear();
            }
            if let Some(i) = rows.iter().position(|row| row.key == "row-items-heading") {
                heading.control = rows.remove(i).control;
            }
            for row in rows.iter_mut() {
                if row.key == "row-items"
                    && let Control::Field { placeholder, .. } = &mut row.control
                {
                    *placeholder = format!("Search {} items", items.items.len());
                }
                if row.key.starts_with("row-item-") {
                    row.control = Control::Opens(Act::Expand(row.key.clone()));
                    if row.aside.is_none() && !row.tags.is_empty() {
                        row.aside = Some(row.tags.join(" · "));
                    }
                    row.tags.clear();
                } else if row.key == "row-items-empty" {
                    row.layout = Layout::Beside;
                    row.title = "Let agents sign in without seeing your passwords".into();
                    row.detail =
                        "Add what they may use. They ask when they need something else.".into();
                    if let Control::Steps(steps) = &mut row.control {
                        for step in steps.iter_mut() {
                            step.picks
                                .retain(|p| !matches!(&p.act, Some(Act::Sheet(_))));
                            if matches!(&step.act, Some(Act::Sheet(_))) {
                                step.label = "Import…".into();
                            }
                        }
                        steps.sort_by_key(|s| s.style == Style::Primary);
                    }
                } else if row.key.starts_with("row-integration-")
                    && let Control::Opens(act) = &row.control
                {
                    row.control =
                        Control::Buttons(vec![Push::new("Open Integrations", act.clone())]);
                    row.badge = None;
                }
            }
            if let Some(first) = rows.first_mut() {
                first.apart = true;
            }
        }
        let mut top = Vec::new();
        if let Control::Steps(steps) = &mut heading.control {
            for step in steps.iter_mut() {
                step.picks.retain(|pick| {
                    if matches!(&pick.act, Some(Act::Sheet(_))) {
                        more.push(pick.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            if let Some((row, action)) = page
                .action("export", "export")
                .filter(|_| !items.items.is_empty())
            {
                let push = described::push(row, action, &drawing);
                more.push(MenuPick {
                    label: push.label,
                    icon: None,
                    act: push.act,
                    divider: false,
                    heading: None,
                    detail: None,
                });
            }
            if let Some(pause) = page.row("pause") {
                let mut row = described::row(pause, &drawing);
                if let Control::Switch { on, act } = row.control {
                    if on {
                        row.title = "Paused. No agent can use anything in the Vault.".into();
                        row.detail.clear();
                        row.control = Control::Buttons(vec![Push {
                            label: "Let Them Go On".into(),
                            act,
                            removes: false,
                            detail: None,
                            checked: false,
                            divider: false,
                            heading: None,
                        }]);
                        row.account_layout = Some(rows::AccountLayout::Banner);
                        top.push(card(vec![row]));
                    } else {
                        more.push(MenuPick {
                            label: pause.title.clone(),
                            icon: None,
                            act,
                            divider: true,
                            heading: None,
                            detail: None,
                        });
                    }
                }
            }
            if !more.is_empty() && !items.items.is_empty() {
                steps.push(Step {
                    label: "…".into(),
                    icon: None,
                    act: None,
                    style: Style::Quiet,
                    picks: more,
                });
            }
        }
        top.insert(0, card(vec![heading]));
        if let Some(said) = self
            .old_sign_ins
            .as_ref()
            .filter(|_| self.old_sign_ins_here())
        {
            top.push(old_sign_ins::block(said));
        }
        let mut bottom = vec![];
        for block in blocks {
            match &block {
                Block::Group(_, _, rs) if rs.is_empty() => continue,
                Block::Group(_, _, rs)
                    if rs[0].key.starts_with("row-activity")
                        || rs[0].key.starts_with("row-vault-")
                        || rs[0].key == "row-tokens" =>
                {
                    bottom.push(block)
                }
                _ => top.push(block),
            }
        }
        if !items.items.is_empty() {
            if let Some(entry) = self
                .entries(Side::Yours)
                .into_iter()
                .flat_map(|entry| entry.sections)
                .find(|s| s.id == "browser")
            {
                let mut browser = self.blocks(&entry);
                if let Some(Block::Group(_, _, rows)) = browser.first_mut()
                    && let Some(row) = rows.first_mut()
                {
                    row.apart = true;
                }
                top.extend(browser);
            }
        }
        top.extend(bottom);
        top
    }

    fn vault_item(&self, page: &Page, item: &Description) -> Vec<Block> {
        let drawing = self.drawing("vault");
        let back = Step {
            label: "‹ Vault".into(),
            icon: None,
            style: Style::Quiet,
            act: Some(Act::Expand(described::key(&item.id))),
            picks: vec![],
        };
        let mut nav = Row::new("vault-back", "", "", Control::Steps(vec![back]));
        nav.layout = Layout::Heading;
        let mut buttons = vec![];
        let mut menu = vec![];
        let mut why = item.why_not();
        for action in &item.actions {
            if action.id == "who" {
                continue;
            }
            let push = described::push(item, action, &drawing);
            if push.act.is_none() {
                why = why.or(action.why_not());
                continue;
            }
            if action.id == "edit" {
                buttons.push(push)
            } else {
                menu.push(push)
            }
        }
        let mut title = Row::new(
            "vault-name",
            item.title.clone(),
            "",
            Control::Thing {
                buttons,
                menu,
                switch: None,
                busy: None,
            },
        );
        title.layout = Layout::Heading;
        let mut blocks = vec![card(vec![nav, title])];
        if let Some(line) = why.or(item.line.as_deref()) {
            blocks.push(rows::note("vault-line", line, false));
        }
        let mut rows = vec![];
        if let Some(action) = item.find_action("who")
            && let Some(form) = &action.form
        {
            let open = described::push(item, action, &drawing).act;
            if let Some(reason) = action.why_not().filter(|r| Some(*r) != why) {
                blocks.push(rows::note("vault-owner", reason, false));
            }
            for field in &form.fields {
                let Some(mode) = field
                    .value
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .filter(|v| *v != "no")
                else {
                    continue;
                };
                let Some(choice) = field.choices.iter().find(|c| c.id == mode) else {
                    continue;
                };
                let control = if let Some(act) = open.as_ref().filter(|_| field.why_not().is_none())
                {
                    Control::Menu { lines: Vec::new(),
                        shown: Some(choice.title.clone()),
                        choices: field
                            .choices
                            .iter()
                            .map(|pick| {
                                let change = Act::VaultAccess(
                                    Box::new(act.clone()),
                                    field.id.clone(),
                                    pick.id.clone(),
                                );
                                (
                                    pick.title.clone(),
                                    pick.line.clone(),
                                    None,
                                    Some(change),
                                    pick.id == mode,
                                )
                            })
                            .collect(),
                    }
                } else {
                    Control::Text(choice.title.clone())
                };
                let mut row = Row::new(
                    format!("access-{}", field.id),
                    field.title.clone(),
                    field.line.clone().unwrap_or_default(),
                    control,
                );
                row.why = field.why_not().map(str::to_owned);
                row.leading = field
                    .face
                    .as_ref()
                    .map_or(Leading::Icon(IconName::Bot), |face| Leading::Face {
                        bot: face.bot.clone(),
                        look: face.look.clone(),
                    });
                rows.push(row);
            }
            if let Some(act) = open {
                rows.push(Row::new(
                    "vault-recipient",
                    "",
                    "",
                    Control::Buttons(vec![Push::new("Add a Bot or Project…", act)]),
                ));
            }
        } else {
            for id in ["vault-computers", "vault-bots"] {
                if let Some(row) = page.row(id) {
                    rows.push(described::row(row, &drawing));
                }
            }
            if rows.is_empty()
                && let Some(aside) = &item.aside
            {
                rows.push(Row::new("vault-access", aside.clone(), "", Control::None));
            }
        }
        if !rows.is_empty() {
            blocks.push(Block::Group("Who Can Use It".into(), String::new(), rows));
        }
        blocks
    }
}
