//! Each row reads its own authenticated connection. Dropping a row drops
//! the task that can publish its reply, including on A → B → A.
use super::*;
use kuvo_box::{
    areas::FleetUpdate,
    boxes::Reach,
    update_menu::{self, Mark, Read, Request, Status},
};
use std::time::SystemTime;

#[derive(Default)]
pub(super) struct Checks {
    work: Option<String>,
    target: String,
    wake: u64,
    rows: HashMap<String, Check>,
    tick: Option<Task<()>>,
    last: Option<SystemTime>,
}

struct Check {
    generation: Option<u64>,
    reach: Reach,
    listed: Option<FleetUpdate>,
    read: Read,
    request: Request,
    task: Option<Task<()>>,
}

fn read(client: BoxClient) -> Read {
    let start = client.transport().refresh();
    match client.get("kuvo/info") {
        Ok(receipt) if start == client.transport().refresh() => Read::Answer(receipt),
        _ => Read::Timeout,
    }
}

pub(crate) struct Menu {
    pub heading: update_menu::Heading,
    pub rows: Vec<FleetRow>,
    pub target: String,
}

impl Workspace {
    fn work_computer(&self, cx: &App) -> Option<String> {
        let switching = self.switching()?;
        let shown = || switching.shown.clone();
        if self.bot_chat().is_some() {
            return self.bot_chat.as_ref()?.computer.clone().or_else(shown);
        }
        if self.area == Area::Bots
            && let Some(page) = self
                .area_view(Area::Bots)
                .and_then(|view| view.read(cx).page())
            && let Some(key) = page.read(cx).new_bot_destination()
        {
            return Some(key.to_owned());
        }
        if self.area == Area::Sessions {
            if self.restoring.session.is_some() {
                return None;
            }
            if let Some(session) = self.opened() {
                if self.listing.facts(session).is_none()
                    && !self.started_on.contains_key(session)
                    && !self.started.contains_key(session)
                {
                    return None;
                }
                return self
                    .listing
                    .computer_of(session)
                    .map(|on| on.id.clone())
                    .or_else(|| self.started_on.get(session).cloned())
                    .or_else(shown);
            }
            if let Some(key) = self.landing.read(cx).runs_on() {
                return Some(key.to_owned());
            }
        }
        self.update_sources.as_ref()?.nearest_key()
    }

    fn app_update(&self, cx: &App) -> crate::updates::Facts {
        crate::updates::Updates::get(cx)
            .map(|app| app.read(cx).facts().clone())
            .unwrap_or_else(|| crate::updates::Facts::without(crate::updates::version(), ""))
    }

    pub(super) fn refresh_updates(&mut self, cx: &mut Context<Self>) {
        let Some(sources) = self.update_sources.as_ref() else {
            self.update_reads = Checks::default();
            return;
        };
        let wake = sources.wake_count();
        let woke = self.update_reads.last.is_some_and(|t| {
            self.update_reads.wake != wake
                || t.elapsed().map_or(true, |d| d > Duration::from_secs(5))
        });
        if woke && let Some(group_chats) = self.area_view(Area::Bots).and_then(|view| view.read(cx).group_chats()).cloned() {
            group_chats.update(cx, |group_chats, cx| group_chats.woke(cx));
        }
        if woke && let Some(app) = crate::updates::Updates::get(cx) {
            app.update(cx, |app, cx| app.woke(cx));
        }
        let work = self.work_computer(cx);
        let app = self.app_update(cx);
        let summary = self.fleet_header();
        if summary.is_none() && app.ready.is_none() && app.back.is_none() {
            self.update_reads = Checks::default();
            return;
        }
        let target = update_menu::target(
            summary.map_or(&app.version, |s| &s.target),
            &app.version,
            app.ready.as_deref(),
            app.back.as_ref().map(|(v, _)| v.as_str()),
        )
        .to_owned();
        let checks = &mut self.update_reads;
        if checks.work != work || checks.wake != wake || checks.target != target || woke {
            checks.rows.clear();
            checks.work = work;
            checks.target = target;
            checks.wake = wake;
        }
        checks.last = Some(SystemTime::now());
        if self.live && checks.tick.is_none() {
            checks.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    if this
                        .update(cx, |this, cx| {
                            let Some(sources) = &this.update_sources else {
                                return;
                            };
                            let checks = &this.update_reads;
                            let age = if this.fleet_card.open { 12 } else { 30 };
                            if checks.last.is_some_and(|last| {
                                last.elapsed().map_or(true, |d| d > Duration::from_secs(5))
                            }) || checks.wake != sources.wake_count()
                                || checks.rows.iter().any(|(key, check)| {
                                    let expiry = if check.read == Read::Checking {
                                        Request::TIMEOUT
                                    } else {
                                        Duration::from_secs(age)
                                    };
                                    check.request.age(SystemTime::now()) >= expiry
                                        || check.generation
                                            != sources
                                                .client(key)
                                                .map(|client| client.transport().known_generation())
                                })
                            {
                                cx.notify();
                            } else {
                                this.update_reads.last = Some(SystemTime::now());
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        let Some(list) = self.switching.as_ref() else {
            return;
        };
        checks
            .rows
            .retain(|k, _| list.rows.iter().any(|r| r.key() == k));
        for row in &list.rows {
            let key = row.key().to_owned();
            let listed = &row.computer.fleet_update;
            let selected = checks.work.as_ref() == Some(&key);
            if !selected && !self.fleet_card.open {
                checks.rows.remove(&key);
                continue;
            }
            let client = sources.client(&key);
            let generation = client
                .as_ref()
                .map(|client| client.transport().known_generation());
            if let Some(check) = checks.rows.get_mut(&key)
                && check.generation == generation
                && check.reach == row.reach
                && &check.listed == listed
            {
                let age = check.request.age(SystemTime::now());
                if check.read == Read::Checking && age >= Request::TIMEOUT {
                    check.task = None;
                    check.read = Read::Timeout;
                }
                if age < Duration::from_secs(if self.fleet_card.open { 12 } else { 30 }) {
                    continue;
                }
            }
            let mut check = Check {
                generation,
                reach: row.reach.clone(),
                listed: listed.clone(),
                read: Read::Checking,
                request: Request::at(SystemTime::now()),
                task: None,
            };
            if matches!(row.reach, Reach::Away(_)) {
                check.read = Read::Offline;
            } else if let Some(client) = client {
                if self.live {
                    let id = key.clone();
                    let sent = check.request.clone();
                    check.task = Some(cx.spawn(async move |this, cx| {
                        let answer = cx
                            .background_executor()
                            .spawn(async move { read(client) })
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if let Some(check) = this.update_reads.rows.get_mut(&id)
                                && let Some(answer) =
                                    check.request.accept(&sent, answer, SystemTime::now())
                            {
                                check.read = answer;
                                check.task = None;
                                cx.notify();
                            }
                        });
                    }));
                } else {
                    check.read = read(client);
                }
            } else if row.computer.reach == "away" {
                check.read = Read::Offline;
            } else if row.reach != Reach::Connecting {
                check.read = Read::Timeout;
            }
            checks.rows.insert(key, check);
        }
    }

    pub(crate) fn updates_menu(&self, cx: &App) -> Option<Menu> {
        let list = self.switching()?;
        let checks = &self.update_reads;
        let target = checks
            .work
            .as_ref()
            .and_then(|key| checks.rows.get(key))
            .map_or(checks.target.as_str(), |check| {
                check.read.target(&checks.target)
            })
            .to_owned();
        if target.is_empty() {
            return None;
        }
        let facts = self.app_update(cx);
        let app = Status::app(
            &facts.version,
            &target,
            facts.ready.as_deref(),
            facts.back.as_ref(),
        );
        let mut rows = vec![menu_row("app", "Kuvo app".into(), &app, None)];
        let mut work = None;
        let local = self.update_sources.as_ref().and_then(|b| b.nearest_key());
        let mut computers = list.rows.iter().collect::<Vec<_>>();
        computers.sort_by_key(|r| {
            (
                local.as_deref() != Some(r.key()),
                self.update_reads.work.as_deref() != Some(r.key()),
            )
        });
        for row in computers {
            let key = row.key();
            let name = &row.computer.name;
            let selected = self.update_reads.work.as_deref() == Some(key);
            let read = self
                .update_reads
                .rows
                .get(key)
                .map(|r| &r.read)
                .unwrap_or(&Read::Checking);
            let update = row
                .computer
                .fleet_update
                .as_ref()
                .filter(|u| u.target == target);
            let build = update.map(|u| update_menu::ListedBuild {
                current: u.current.as_deref(),
                current_sha256: u.current_sha256.as_deref(),
                target_sha256: u.target_sha256.as_deref(),
            });
            let status = read.status_with_build(name, &target, build);
            if selected {
                work = Some((name.as_str(), status.clone()));
            }
            let label = if local.as_deref() == Some(key) {
                format!("{name} (this computer)")
            } else if selected
                && (self.bot_chat().is_some()
                    || self.area == Area::Sessions && self.opened().is_some())
            {
                format!("{name} (this conversation)")
            } else if selected {
                format!("{name} (Runs on)")
            } else {
                name.clone()
            };
            rows.push(menu_row(key, label, &status, update));
        }
        let heading = update_menu::heading(&target, &app, work.as_ref().map(|(n, s)| (*n, s)));
        Some(Menu {
            heading,
            rows,
            target,
        })
    }
}

fn menu_row(key: &str, name: String, status: &Status, update: Option<&FleetUpdate>) -> FleetRow {
    use crate::fleet::{Line, Phase, Standing, Tone};
    let (tone, phase) = match status.mark {
        Mark::Current => (Tone::Done, Some(Phase::Done)),
        Mark::Checking => (Tone::Working, Some(Phase::GettingReady(None))),
        Mark::Prepared => (Tone::Working, Some(Phase::Ready)),
        Mark::Switching => (Tone::Working, Some(Phase::Switching)),
        Mark::Away => (Tone::Off, Some(Phase::Off)),
        Mark::Failed => (Tone::Warning, None),
    };
    let line = Line {
        tone,
        phase,
        words: status
            .detail
            .clone()
            .unwrap_or_else(|| status.label.clone()),
        brief: status.label.clone(),
        short: None,
    };
    let standing = Standing {
        line,
        target: update.map(|u| u.target.clone()).unwrap_or_default(),
        target_sha256: update.and_then(|u| u.target_sha256.clone()),
        can_update: status.mark == Mark::Failed && update.is_some_and(|u| u.can_retry),
    };
    FleetRow {
        key: key.into(),
        name,
        standing,
    }
}
