//! StatusNotifierItem and its D-Bus menu. The watcher may appear after login.
use super::{Menu, Row, Target, icon, mpsc, watch};
use ksni::{MenuItem, Tray, TrayMethods, menu::{StandardItem, SubMenu}};
use std::{collections::BTreeMap, time::Duration};

struct Item {
    menu: Menu,
    actions: mpsc::Sender<Target>,
    available: watch::Sender<Option<bool>>,
}

fn said(line: &str) -> MenuItem<Item> {
    StandardItem {
        label: line.replace('_', "__"),
        enabled: false,
        ..Default::default()
    }
    .into()
}

fn entry(line: &str, target: &Target) -> MenuItem<Item> {
    let target = target.clone();
    StandardItem {
        label: line.replace('_', "__"),
        activate: Box::new(move |item: &mut Item| {
            let _ = item.actions.try_send(target.clone());
        }),
        ..Default::default()
    }
    .into()
}

impl Tray for Item {
    fn id(&self) -> String {
        "run.kuvo.code".into()
    }
    fn title(&self) -> String {
        self.menu.tooltip.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.title(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.actions.try_send(Target::App);
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [16, 22, 32, 48]
            .into_iter()
            .map(|size| {
                let mut data = icon::rgba(self.menu.mark, true, size);
                for pixel in data.chunks_exact_mut(4) {
                    pixel.rotate_right(1);
                }
                ksni::Icon {
                    width: size as i32,
                    height: size as i32,
                    data,
                }
            })
            .collect()
    }
    fn watcher_online(&self) {
        self.available.send_replace(Some(true));
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.available.send_replace(Some(false));
        true
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.menu
            .rows
            .iter()
            .map(|row| match row {
                Row::Separator => MenuItem::Separator,
                Row::Header(line) => said(line),
                Row::Entry(line, target) => entry(line, target),
                Row::Ask(line, question, target) => SubMenu {
                    label: line.replace('_', "__"),
                    submenu: question
                        .lines
                        .iter()
                        .map(|line| said(line))
                        .chain([MenuItem::Separator, entry(&question.button, target)])
                        .collect(),
                    ..Default::default()
                }
                .into(),
            })
            .collect()
    }
}

pub async fn run(
    mut menus: watch::Receiver<Option<Menu>>,
    actions: mpsc::Sender<Target>,
    available: watch::Sender<Option<bool>>,
) {
    loop {
        let menu = match menus.wait_for(Option::is_some).await {
            Ok(item) => item.clone().unwrap(),
            Err(_) => return,
        };
        let item = Item {
            menu,
            actions: actions.clone(),
            available: available.clone(),
        };
        available.send_replace(None);
        let Ok(handle) = item.assume_sni_available(true).spawn().await else {
            available.send_replace(Some(false));
            // The resident may precede the session bus at sign-in.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(15)) => {},
                result = menus.wait_for(Option::is_none) => if result.is_err() {return;},
            }
            available.send_replace(None);
            continue;
        };
        // A missing watcher reports offline during registration. Only a
        // successful registration with no such report confirms availability.
        available.send_if_modified(|status| {
            if status.is_some() {
                return false;
            }
            *status = Some(true);
            true
        });
        loop {
            tokio::select! {
                result = menus.changed() => {
                    if result.is_err() {break;}
                    let next = menus.borrow_and_update().clone();
                    let Some(next) = next else {break};
                    if handle.update(move |item|item.menu=next).await.is_none() {break;}
                }
                _ = tokio::time::sleep(Duration::from_secs(30)) => if handle.is_closed() {break;},
            }
        }
        handle.shutdown().await;
        available.send_replace(None);
    }
}

// A resident started at boot may have no display. Take just the session's
// display coordinates, never arbitrary environment or commands, for the app.
pub fn display_environment(user: u32) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        env.insert("XDG_RUNTIME_DIR".into(), format!("/run/user/{user}"));
    }
    if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return env;
    }
    if let Ok(session) = std::process::Command::new("/usr/bin/systemctl")
        .envs(&env)
        .args(["--user", "show-environment"])
        .output()
    {
        for line in String::from_utf8_lossy(&session.stdout).lines() {
            if let Some((name, value)) = line.split_once('=')
                && matches!(
                    name,
                    "DISPLAY" | "WAYLAND_DISPLAY" | "XAUTHORITY" | "DBUS_SESSION_BUS_ADDRESS"
                )
            {
                env.insert(name.into(), value.into());
            }
        }
    }
    env
}
