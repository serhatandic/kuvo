//! Overview as sent by the shared settings builder, with disposable computer readings.
use kuvo_protocol::settings_pages::computer::{Computer, Devices, page};
use serde_json::{Value, json};

fn state(here: bool, running: Option<bool>) -> Value {
    let page = page(&Computer {
        title: if here { "This Mac" } else { "Studio" },
        name: "Studio",
        mac: true,
        here,
        running,
        working: None,
        update: &Value::Null,
        main: false,
        devices: Devices::Unread,
        agents_update: false,
        work: None,
        permissions: None,
        screen: None,
        opened: &[],
    });
    page["groups"][0]["rows"][0].clone()
}

#[test]
fn a_remote_mac_explains_how_to_stop_without_opening_the_app() {
    for running in [true, false] {
        let row = state(false, Some(running));
        assert_eq!(row["actions"][0]["id"], "restart");
        assert_eq!(
            row["actions"][1],
            json!({
                "id": "stop",
                "title": "Stop Kuvo…",
                "can": { "why": "Stopping Kuvo disconnects Studio, so you can only stop it there. Click the Kuvo icon in that Mac’s menu bar and choose “Stop Kuvo on this Mac…”." }
            })
        );
    }
}

#[test]
fn an_unread_mac_has_no_stop_or_restart_action() {
    for here in [true, false] {
        let row = state(here, None);
        assert_eq!(row["title"], "Kuvo’s state couldn’t be read");
        assert_eq!(row["tone"], "warning");
        assert!(row.get("actions").is_none());
    }
}
