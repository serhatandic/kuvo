//! Shared request and reply checks for test stand-ins.
use crate::transport::Request;
use std::io::Write;
use std::sync::Mutex;

/// What's wrong with a request, as the box would take it.
pub fn sent_wrong(request: &Request) -> Option<String> {
    let route = kuvo_protocol::route(&request.method, &request.path)?;
    let error = kuvo_protocol::check_shape(route.body?, request.body.as_ref()).err()?;
    Some(format!("was sent a request the box wouldn't take: {error}"))
}

/// What's wrong with an answer, as the box would give it.
pub fn answered_wrong(
    request: &Request,
    status: u16,
    content_type: Option<&str>,
    body: &[u8],
) -> Option<String> {
    let error = kuvo_protocol::check_answer(
        &request.method,
        &request.path,
        status,
        content_type.unwrap_or_default(),
        body,
    )
    .err()?;
    Some(format!("answered {status} as the box wouldn't: {error}"))
}

/// A request's route as the contract names it (`GET kuvo/bots/:id`), else as it was sent.
pub fn named(request: &Request) -> String {
    kuvo_protocol::route(&request.method, &request.path).map_or_else(
        || format!("{} {}", request.method, request.route()),
        |route| format!("{} {}", route.method, route.path),
    )
}

/// Every drift said this run, each once, in the order it was said.
static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The drifts said this run after the first `from`, in order (each once).
pub fn said_since(from: usize) -> Vec<String> {
    SAID.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(from..).map(<[String]>::to_vec).unwrap_or_default()
}

/// Report drift once, aborting in strict tests even when on a transport thread.
pub fn report(route: &str, said: String, strict: bool) {
    let said = format!("{route} {said}");
    let first = {
        let mut all = SAID.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let first = !all.contains(&said);
        if first {
            all.push(said.clone());
        }
        first
    };
    if first {
        // Straight to stderr, past a test's captured output, so it's seen from any thread; and the run
        // stopped whole, since a panic on one of the client's own threads wouldn't fail the test.
        let thread = std::thread::current();
        let during = thread
            .name()
            .map(|name| format!(" (in {name})"))
            .unwrap_or_default();
        let _ = writeln!(
            std::io::stderr(),
            "The stand-in has drifted from the box{during}: {said}"
        );
    }
    if strict && std::env::var("STAND_IN_DRIFT").as_deref() != Ok("list") {
        std::process::abort();
    }
}
