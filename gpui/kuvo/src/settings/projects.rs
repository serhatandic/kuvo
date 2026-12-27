//! Only the open Permissions page follows the choices kept on each computer. A review opens
//! that folder's live question here, with the same controls as in its conversation.
use super::*;
use crate::ask_card::AskCard;
use kuvo_box::project_starts::{Choices, Saved, title};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Permissions {
    places: BTreeMap<String, Place>,
    review: Option<Review>,
    problems: HashMap<String, String>,
    changed: std::collections::HashSet<String>,
}

struct Place {
    name: String,
    state: Reading<Choices>,
    _watch: Option<Task<()>>,
}

struct Review {
    on: String,
    card: Entity<AskCard>,
    _observe: Subscription,
}

fn key(on: &str, folder: &str) -> String {
    format!("project-choice-{on}-{folder}")
}

impl SettingsView {
    fn project_client(&self, on: &str) -> Option<BoxClient> {
        if on.is_empty() { Some(self.home.clone()) } else { self.computer_client(on).map(|(client, _)| client) }
    }

    pub(super) fn set_projects_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !visible {
            for place in self.projects.places.values_mut() {
                place._watch = None;
            }
        }
        if let Some(review) = &self.projects.review {
            review.card.update(cx, |card, cx| card.set_project_visible(visible, cx));
        }
    }

    fn follow_choices(&mut self, cx: &mut Context<Self>) {
        if self.covered { return; }
        let mut places = vec![(String::new(), self.this_box.clone(), true)];
        if let Reading::Ready(computers) = &self.computers {
            places.extend(computers.iter().filter(|c| !c.here).map(|c| (c.key.clone(), c.name.clone(), c.reach == "connected")));
        }
        self.projects.places.retain(|on, _| places.iter().any(|(key, ..)| key == on));
        for (id, name, online) in places {
            let client = online.then(|| self.project_client(&id)).flatten();
            let place = self.projects.places.entry(id.clone()).or_insert_with(|| Place {
                name: name.clone(),
                state: Reading::NotYet,
                _watch: None,
            });
            place.name = name;
            let Some(client) = client else {
                place._watch = None;
                place.state = Reading::Failed(format!("{} is out of reach.", place.name));
                continue;
            };
            if place._watch.is_some() {
                continue;
            }
            if !matches!(place.state, Reading::Ready(_)) {
                place.state = Reading::NotYet;
            }
            let stream = client.follow_project_choices();
            place._watch = Some(cx.spawn(async move |this, cx| {
                while let Ok(update) = stream.updates().recv().await {
                    if this
                        .update(cx, |this, cx| {
                            let Some(place) = this.projects.places.get_mut(&id) else { return };
                            place.state = match update {
                                Followed::Now(rows) if rows.unread.is_none() => Reading::Ready(rows),
                                Followed::Now(rows) => Reading::Failed(format!("{} · {}", place.name, rows.unread.unwrap_or_default())),
                                Followed::Failed(e) if e.status() == Some(404) => Reading::Ready(Choices::default()),
                                Followed::Failed(e) => Reading::Failed(format!("Couldn’t read project choices on {}. {e}", place.name)),
                            };
                            this.rebuild(cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    pub(super) fn project_items(&mut self, open: bool, items: &mut Vec<Item>, cx: &mut Context<Self>) {
        if !open || (self.live && !self.visible) {
            self.projects = Permissions::default();
            return;
        }
        if self.live {
            self.follow_choices(cx);
            if self
                .projects
                .review
                .as_ref()
                .is_some_and(|r| !self.projects.places.get(&r.on).is_some_and(|place| matches!(place.state, Reading::Ready(_))))
            {
                self.projects.review = None;
            }
        }
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        for (id, place) in &self.projects.places {
            let choices = match &place.state {
                Reading::Ready(choices) => choices,
                Reading::Failed(why) => {
                    // An offline computer is followed again as soon as it's reachable.
                    // A failed read on a reachable one can be retried here.
                    lines.push(Item::Note {
                        key: format!("projects-{id}"),
                        words: why.clone(),
                        busy: false,
                        warning: place._watch.is_some(),
                    });
                    continue;
                }
                _ => {
                    lines.push(Item::Asked { key: format!("projects-{id}"), words: format!("Checking {}…", place.name) });
                    continue;
                }
            };
            for saved in choices.rows.values() {
                let mut label = title(&saved.project);
                if let Some(name) = saved.name.as_ref().filter(|name| !name.is_empty()) {
                    label.push_str(&format!(" · {name}"));
                }
                let computer = if id.is_empty() { place.name.replacen("This ", "this ", 1) } else { place.name.clone() };
                let key = key(id, &saved.folder);
                let status = if saved.allowed && self.projects.changed.contains(&key) {
                    "Previously allowed"
                } else if saved.unasked {
                    "Starts without asking in Full Access"
                } else if saved.allowed {
                    "Allowed"
                } else {
                    "Off"
                };
                let detail = format!("{status} on {computer} · {}", saved.folder);
                let failed = self.projects.problems.get(&key);
                let action = if !saved.starts() || self.projects.changed.contains(&key) {
                    "Review"
                } else if failed.is_some() {
                    "Try Again"
                } else {
                    "Turn Off"
                };
                let mut push = Push::new(action, Act::Project { on: id.clone(), saved: saved.clone() });
                if self.tasks.contains_key(&key) {
                    push.act = None;
                    push.label = "Saving…".into();
                }
                let mut row = Row::new(key, label, detail, Control::Buttons(vec![push]));
                row.problem = failed.cloned();
                rows.push((saved.starts(), row));
            }
        }
        if rows.is_empty() && lines.is_empty() && self.projects.review.is_none() {
            return;
        }
        let mut group = vec![Item::Group {
            label: "Project Tools".into(),
            words: "Your choices apply to all agents in each folder on that computer until the project’s settings change.".into(),
            mark: None,
        }];
        rows.sort_by_key(|(starts, _)| !starts);
        let count = rows.len();
        for (ix, (_, row)) in rows.into_iter().enumerate() {
            let reviewing = self
                .projects
                .review
                .as_ref()
                .filter(|r| r.card.read(cx).project_folder().is_some_and(|folder| key(&r.on, folder) == row.key));
            group.push(Item::Row { row: Box::new(row), first: ix == 0, last: ix + 1 == count });
            if let Some(review) = reviewing {
                let card = review.card.read(cx);
                if card.is_asking() {
                    group.push(Item::ProjectReview(review.card.downgrade()));
                } else if let Some(line) = AskCard::project_notice(&review.card, cx) {
                    group.push(Item::Note {
                        key: "project-review-note".into(),
                        words: line.words.to_string(),
                        busy: false,
                        warning: line.tone == kuvo_ui::Tone::Warning,
                    });
                } else {
                    group.push(Item::Asked { key: "project-review-loading".into(), words: "Checking this project…".into() });
                }
            }
        }
        group.extend(lines);
        let at = items.iter().enumerate().filter(|(_, item)| matches!(item, Item::Group { .. })).nth(1).map_or(items.len(), |(i, _)| i);
        items.splice(at..at, group);
    }

    pub(super) fn retry_project_read(&mut self, key: &str, cx: &mut Context<Self>) {
        if key == "project-review-note" {
            if let Some(review) = &self.projects.review {
                review.card.update(cx, |card, cx| card.retry_read(cx));
            }
        } else if let Some(id) = key.strip_prefix("projects-") {
            self.projects.places.remove(id);
            self.rebuild(cx);
        }
    }

    pub(super) fn project_action(&mut self, on: String, saved: Saved, cx: &mut Context<Self>) {
        let Some(client) = self.project_client(&on) else { return };
        let Some(place) = self.projects.places.get(&on) else { return };
        let Reading::Ready(choices) = &place.state else { return };
        if choices.rows.get(&saved.folder) != Some(&saved) {
            return;
        }
        let key = key(&on, &saved.folder);
        if self.tasks.contains_key(&key) {
            return;
        }
        self.projects.problems.remove(&key);
        self.projects.review = None;
        if saved.starts() && !self.projects.changed.remove(&key) {
            self.run_on(
                client,
                key.clone(),
                move |client| client.turn_off_project(&saved),
                move |this, result, cx| {
                    this.tasks.remove(&key);
                    if let Err(error) = result {
                        let reason = if error.status() == Some(409) {
                            this.projects.changed.insert(key.clone());
                            "This project changed. Review its current settings.".into()
                        } else {
                            format!("Couldn’t turn it off. {error}")
                        };
                        this.projects.problems.insert(key, reason);
                    }
                    this.rebuild(cx);
                },
                cx,
            );
        } else {
            let card = cx.new(|cx| AskCard::new(client, String::new(), (!on.is_empty()).then_some(on.as_str()), cx));
            card.update(cx, |card, cx| {
                card.on_computer(Some(place.name.clone()), None, cx);
                card.follow_project(Some(saved.folder), true, cx);
            });
            self.review_project(on, card, cx);
        }
        self.rebuild(cx);
    }

    fn review_project(&mut self, on: String, card: Entity<AskCard>, cx: &mut Context<Self>) {
        let observe = cx.observe(&card, |this, card, cx| {
            if !card.read(cx).reviewing_project() && AskCard::project_notice(&card, cx).is_none() {
                this.projects.review = None;
            }
            this.rebuild(cx);
        });
        self.projects.review = Some(Review { on, card, _observe: observe });
    }

    #[cfg(feature = "stand-in")]
    pub fn show_project_review(&mut self, project: kuvo_box::project_starts::Project, cx: &mut Context<Self>) {
        let card = cx.new(|cx| AskCard::new(self.home.clone(), String::new(), None, cx));
        card.update(cx, |card, cx| card.review_sample(project, cx));
        self.review_project(String::new(), card, cx);
        self.rebuild(cx);
    }

    #[cfg(feature = "stand-in")]
    pub fn show_project_choices(&mut self, choices: Choices, cx: &mut Context<Self>) {
        self.projects.places.insert(String::new(), Place { name: "This Mac".into(), state: Reading::Ready(choices), _watch: None });
        self.rebuild(cx);
    }

    #[cfg(feature = "stand-in")]
    pub fn project_choice_moment(&mut self, moment: &str, folder: &str, cx: &mut Context<Self>) {
        let row = key("", folder);
        match moment {
            "empty" => self.projects.places.clear(),
            "loading" => self.projects.places.get_mut("").unwrap().state = Reading::NotYet,
            "failed" => {
                self.projects.problems.insert(row, "Couldn’t turn it off. Your choice couldn’t be saved.".into());
            }
            "read-failed" => {
                let place = self.projects.places.get_mut("").unwrap();
                place.state = Reading::Failed("Couldn’t read your project choices on this Mac.".into());
                place._watch = Some(Task::ready(()));
            }
            "away" => {
                self.projects.places.insert(
                    "studio-mini".into(),
                    Place { name: "studio-mini".into(), state: Reading::Failed("studio-mini is out of reach.".into()), _watch: None },
                );
            }
            "saving" => {
                self.tasks.insert(row, Task::ready(()));
            }
            "changed" => {
                self.projects.changed.insert(row.clone());
                self.projects.problems.insert(row, "This project changed. Review its current settings.".into());
            }
            _ => return,
        }
        self.rebuild(cx);
    }
}
