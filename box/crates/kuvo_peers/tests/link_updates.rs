//! Two device writers loaded before either save, sharing one real link file.
use kuvo_peers::{
    devices::{Devices, Request},
    session::ComputerKind,
};
use kuvo_server::{Caller, LocalOrigin, Transport};
use kuvo_wire::keys::encode;
use serde_json::{Value, json};

#[tokio::test]
async fn concurrent_device_updates_keep_both_grants_and_other_link_fields() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("run/link.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        json!({
            "key": encode(&[1;32]), "secret": encode(&[2;32]),
            "relay": "wss://example.invalid", "other": {"kept":true}
        })
        .to_string(),
    )
    .unwrap();
    let first = Devices::load(home.path(), "Here".into(), ComputerKind::Machine)
        .await
        .unwrap()
        .devices;
    let second = Devices::load(home.path(), "Here".into(), ComputerKind::Machine)
        .await
        .unwrap()
        .devices;
    let caller = Caller::Local(Transport::Http {
        origin: LocalOrigin::App,
        internal: true,
    });
    let request = |key| {
        serde_json::from_value::<Request>(json!({
            "key": encode(&[key;32]), "name": "Device", "kind": "desktop"
        }))
        .unwrap()
    };
    let (a, b) = tokio::join!(
        first.pair(request(3), 1000, &caller),
        second.pair(request(4), 1000, &caller)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let phones = saved["phones"].as_array().unwrap();
    assert_eq!(phones.len(), 2);
    for (key, pairing) in [(3, a), (4, b)] {
        assert!(
            phones
                .iter()
                .any(|row| row["key"] == encode(&[key; 32]) && row["pairing"] == pairing)
        );
    }
    assert_eq!(saved["other"], json!({"kept":true}));
}
