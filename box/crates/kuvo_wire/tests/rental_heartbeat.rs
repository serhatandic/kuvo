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
