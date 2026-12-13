//! Protocol agreement with the account service's X25519 + HMAC heartbeat, using synthetic keys.
use kuvo_wire::keys::{RentalHeartbeat, decode_exact};

#[test]
fn heartbeat_is_bound_to_the_rental_and_demand_revision() {
    // The expected bytes are from Node's crypto implementation used by the account broker.
    let broker = decode_exact("zo060cy2M-x7cMF4FKXHbs0CloUFDTRHRboFhw5YfVk").unwrap();
    let mut heartbeat = RentalHeartbeat {
        nonce: 4,
        at: 1000,
        revision: 3,
        deadline: Some(2000),
        drained: false,
        joined: true,
        demand_revision: 7,
        is_main: None,
    };
    let expected = "247a5e53832d0d75da87e41fc87c15976287bc8f3fd8fbd4feaba686e89aa832";
    assert_eq!(
        heartbeat.proof("sbx_test", [1; 32], broker).as_deref(),
        Some(expected)
    );
    assert_ne!(
        heartbeat.proof("sbx_other", [1; 32], broker).as_deref(),
        Some(expected)
    );
    heartbeat.demand_revision += 1;
    assert_ne!(
        heartbeat.proof("sbx_test", [1; 32], broker).as_deref(),
        Some(expected)
    );
    assert_eq!(heartbeat.proof("sbx_test", [1; 32], [0; 32]), None);
}

#[test]
fn whether_it_is_main_is_signed_last_when_said() {
    // The expected bytes are from Node's crypto, as the account broker signs
    // ["rental-heartbeat-v1", rental, nonce, at, revision, deadline, drained, joined, demandRevision, isMain].
    let broker = decode_exact("zo060cy2M-x7cMF4FKXHbs0CloUFDTRHRboFhw5YfVk").unwrap();
    let heartbeat = |is_main| RentalHeartbeat {
        nonce: 4,
        at: 1000,
        revision: 3,
        deadline: Some(2000),
        drained: false,
        joined: true,
        demand_revision: 7,
        is_main,
    };
    let proof = |is_main| heartbeat(is_main).proof("sbx_test", [1; 32], broker);
    assert_eq!(proof(Some(true)).as_deref(), Some("4870d9a29dfd2ab5abc2b14ee57d47f882fa45643562eaf0b41b0a6593bf329d"));
    assert_eq!(proof(Some(false)).as_deref(), Some("af6681eeeb7a2ad8e99b856b65d223112d694d2b2b252bf149d71bd1dc00818b"));
    assert_eq!(proof(None).as_deref(), Some("247a5e53832d0d75da87e41fc87c15976287bc8f3fd8fbd4feaba686e89aa832"));
    // Sent beside the proof under the name the broker reads, and not at all when unsaid.
    assert_eq!(serde_json::to_value(heartbeat(Some(true))).unwrap()["isMain"], true);
    assert!(serde_json::to_value(heartbeat(None)).unwrap().get("isMain").is_none());
}
