// The session start route through a real dispatcher and rental gate.
use http::{HeaderMap, Method, StatusCode};
use kuvo_os::rental::{self, Gate};
use kuvo_protocol::routes::post_kuvo_sessions;
use kuvo_server::{
    Access, Caller, DispatchRequest, LineTiming, LocalOrigin, Refusal, Registry, Transport,
};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[tokio::test(start_paused = true)]
async fn a_start_waits_for_the_broker_to_release_the_fence() {
    let gate = Gate::new();
    assert!(rental::activate(gate.clone()));
    let mut routes = Registry::new();
    routes.register::<post_kuvo_sessions::Spec, _, _>(Access::Any, |_| async {
        Err(Refusal::new(StatusCode::BAD_REQUEST, "Missing task"))
    });
    let dispatch = routes.build(LineTiming::default());
    let start = || {
        dispatch.dispatch(
            DispatchRequest {
                method: Method::POST,
                path: "kuvo/sessions".into(),
                headers: HeaderMap::new(),
                body: "{}".into(),
                caller: Caller::Local(Transport::Http {
                    origin: LocalOrigin::App,
                    internal: false,
                }),
            },
            CancellationToken::new(),
        )
    };
    let lease = Duration::from_secs(600);
    assert_eq!(start().await.status, StatusCode::PAYMENT_REQUIRED);
    gate.authorize(lease, 1);
    gate.keep_fenced(lease);
    let pending = start();
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), &mut pending)
            .await
            .is_err()
    );
    // The request withdraws standby on the next heartbeat. A paid reply
    // to the previous drain or a stop still in progress cannot admit it.
    assert!(gate.drain(None, |_| true).is_err());
    gate.authorize_heartbeat(lease, 1, true);
    assert_eq!(gate.blocked(), Some(rental::Blocked::Sleeping));
    gate.keep_fenced(lease);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), &mut pending)
            .await
            .is_err()
    );
    gate.authorize_heartbeat(lease, 1, false);
    assert_eq!(pending.await.status, StatusCode::BAD_REQUEST);
    gate.keep_fenced(lease);
    assert_eq!(start().await.status, StatusCode::SERVICE_UNAVAILABLE);
}
