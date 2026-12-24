//! The states of the pages about one thing, for pictures (`market-page-<state>`): what's opened
//! first, then what's done once the box has answered.

use super::home::Half;
use super::*;

const STATE: &str = "market-page-";

fn state(slug: &str) -> Option<&str> {
    Some(slug.strip_prefix(STATE)?.trim_end_matches("-narrow"))
}

impl MarketplaceView {
    pub(super) fn sample_page(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        match state(slug).unwrap_or_default() {
            "skill-offer" | "skill-added" => {
                self.show_half(Half::Browse, cx);
                self.open_skill("kuvo-export", window, cx);
            }
            "update" => self.open_update("pr-checklist", window, cx),
            state if state.starts_with("skill") => self.open_skill("pr-checklist", window, cx),
            "deleted" | "restored" => self.open_deleted(window, cx),
            "removed" | "remove" => self.open_skill("pr-checklist", window, cx),
            "app-offer" | "app-waiting" => self.open_app("atlassian", window, cx),
            "app-public" => self.open_app("huggingface", window, cx),
            "app-key" => self.open_app("github", window, cx),
            "app-needs" | "app-refused" => self.open_app("linear", window, cx),
            "app-command" => self.open_app("local:mini-key:postgres", window, cx),
            state if state.starts_with("app") => self.open_app("notion", window, cx),
            "turn-list" | "turn-one-list" => self.show_half(Half::Yours, cx),
            "turn-public" => self.open_app("cloudflare-docs", window, cx),
            "turn-command-off" => self.open_app("local:mini-key:postgres", window, cx),
            state if state.starts_with("turn") => self.open_app("notion", window, cx),
            state if state.starts_with("import") => self.open_import(window, cx),
            "change" => self.open_skill("release", window, cx),
            "change-theirs" => self.open_skill("pr-checklist", window, cx),
            "wait-row" => self.look_at(crate::stand_in::marketplace::looks::WAIT.into(), window, cx),
            "collections" => self.show_half(Half::Browse, cx),
            "service-key" => self.look_at(crate::stand_in::marketplace::looks::KEYED.into(), window, cx),
            "command-added" => self.look_at(crate::stand_in::marketplace::looks::COMMAND.into(), window, cx),
            _ => {}
        }
    }

    pub(super) fn sample_page_next(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let skill_does = |this: &mut Self, id: &str, window: &mut Window, cx: &mut Context<Self>| {
            let Some(Sheet::Skill(SkillSheet { details: Reading::Ready(details), .. })) = &this.sheet else { return };
            let Some(action) = details.item.actions.iter().find(|action| action.id == id).cloned() else { return };
            this.skill_action(&action, window, cx);
        };
        match state(slug).unwrap_or_default() {
            "skill-added" => skill_does(self, "add", window, cx),
            "skill-checked" => skill_does(self, "update-preview", window, cx),
            "skill-checking" => {
                if let Some(Sheet::Skill(sheet)) = &mut self.sheet {
                    sheet.checking = true;
                }
            }
            "skill-off" => self.switch_skill("pr-checklist".into(), false, window, cx),
            "skill-loading" | "skill-failed" => {
                if let Some(Sheet::Skill(sheet)) = &mut self.sheet {
                    sheet.details = if slug.contains("failed") { Reading::Failed("This Mac isn’t answering.".into()) } else { Reading::NotYet };
                }
            }
            "remove" => {
                let Some(Sheet::Skill(SkillSheet { details: Reading::Ready(details), .. })) = &self.sheet else { return };
                if let Some(action) = details.item.actions.iter().find(|action| action.id == "remove").cloned() {
                    self.ask_first(action, window, cx);
                }
            }
            "removed" => skill_does(self, "remove", window, cx),
            "restored" => {
                let id = self.skills_area().and_then(|area| area.here.as_ref()).and_then(|here| here.deleted.as_ref()).and_then(|deleted| deleted.items.first()).map(|item| item.id.clone());
                if let Some(id) = id {
                    self.restore(id, window, cx);
                }
            }
            "app-waiting" => self.app_action("add", window, cx),
            "app-refused" => self.sheet_problem = Some("Linear didn’t accept the sign-in. Try again.".into()),
            "app-connected" => self.connected(cx),
            "app-loading" => {
                if let Some(Sheet::App(sheet)) = &mut self.sheet {
                    sheet.details = Reading::NotYet;
                }
            }
            "turn-menu" | "turn-one-menu" | "turn-one-off-menu" | "turn-two-off-menu" => self.sample_menu(None, window, cx),
            "turn-row-menu" | "turn-older" => self.sample_menu(Some("hetzner-key"), window, cx),
            "turn-turning" => self.sample_turning(Some("hetzner-key"), false),
            "turn-one-turning" => self.sample_turning(None, false),
            "turn-one-turning-on" => self.sample_turning(None, true),
            "turn-failed" => self.turn(Some("hetzner-key".into()), false, window, cx),
            "turn-one-failed" => self.turn(None, false, window, cx),
            "import-loading" => self.sample_import(None, cx),
            "import-chosen" | "import-added" | "import-partly" => self.sample_import(Some(slug.contains("chosen")), cx),
            "new-skill" => self.skill_chat(None, window, cx),
            "change" => self.skill_chat(Some("release".into()), window, cx),
            "change-theirs" => self.skill_chat(Some("pr-checklist".into()), window, cx),
            "wait-row" => self.show_half(Half::Yours, cx),
            "service-key" | "command-added" => self.main_action(window, cx),
            _ => {}
        }
        cx.notify();
    }

    /// The page's own menu open, or a computer's.
    fn sample_menu(&mut self, computer: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.sheet_item().cloned() else { return };
        let menu = match computer {
            Some(computer) => {
                let Some(row) = item.sign_ins.iter().find(|row| row.computer == computer) else { return };
                self.row_menu(row, cx)(window, cx)
            }
            None => {
                let Some(build) = self.page_menu(&item, cx) else { return };
                build(window, cx)
            }
        };
        self.menus.entry(computer.unwrap_or(integration::PAGE_MENU).to_owned()).or_default().clone().open(menu, window, cx);
    }

    fn sample_turning(&mut self, computer: Option<&str>, on: bool) {
        self.working = true;
        if let Some(Sheet::App(sheet)) = &mut self.sheet {
            sheet.checklist.switching = Some(sign_ins::Switching { at: computer.map(str::to_owned), on });
        }
    }
}
