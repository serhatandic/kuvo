//! Count the answers a computer sends, after projection and before transport
//! framing. Only route patterns from the contract may reach the log.
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use http_body_util::BodyExt;
use kuvo_protocol::RelaySize;

use crate::Reply;

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    name: &'static str,
    limit: RelaySize,
}

static MINUTE: Mutex<BTreeMap<&'static str, (u64, u64)>> = Mutex::new(BTreeMap::new());

pub fn take_minute() -> BTreeMap<&'static str, (u64, u64)> {
    std::mem::take(&mut *MINUTE.lock().unwrap_or_else(|e| e.into_inner()))
}

impl Answer {
    /// Use the dispatcher's actual match, including manually registered routes.
    /// A topic may still be projected (Activity) or suppressed. Its final frame
    /// is charged to the matched route when the line sends it.
    pub(crate) fn matched(
        request: &crate::DispatchRequest,
        extensions: &http::Extensions,
        route: Option<&kuvo_protocol::Route>,
    ) -> Option<Self> {
        if !matches!(
            request.caller.transport(),
            crate::Transport::Relay | crate::Transport::AddressedSsh
        ) || request.path.split('?').next() == Some("kuvo/line")
        {
            return None;
        }
        let answer = match route {
            Some(route) => Self::declared(route, &request.path),
            None => Self::route(request.method.as_str(), &request.path),
        };
        if let Some(topic) = extensions.get::<crate::line::OnLine>() {
            let _ = topic.0.set(answer);
            None
        } else {
            Some(answer)
        }
    }

    fn declared(route: &kuvo_protocol::Route, path: &str) -> Self {
        use kuvo_protocol::events::Scope;
        let name = if route.path == "kuvo/agents/api/event" {
            match Scope::requested(path) {
                Scope::Models => "kuvo/agents/api/event.models",
                Scope::Conversation(_)
                    if path.split_once('?').is_some_and(|(_, q)| {
                        q.split('&').any(|field| field.starts_with("step="))
                    }) =>
                {
                    "kuvo/agents/api/event.step"
                }
                Scope::Conversation(_) => "kuvo/agents/api/event.conversation",
                Scope::All => "kuvo/agents/api/event.all",
            }
        } else {
            route.path
        };
        Self {
            name,
            limit: route.relay,
        }
    }

    pub fn route(method: &str, path: &str) -> Self {
        if let Some(route) = kuvo_protocol::route(method, path) {
            return Self::declared(route, path);
        }
        // These are the dispatcher's untyped engine and terminal mounts.
        let path = path.split('?').next().unwrap_or_default();
        let (name, limit) = match path {
            "api/event" => ("api/event", RelaySize::Bytes(2 * 30_000 * 4 + 32 * 1024)),
            "api/pty" => ("api/pty", RelaySize::Bytes(100 * 4096)),
            p if p.starts_with("api/pty/") => ("api/pty/:id", RelaySize::Bytes(1024 * 1024)),
            p if p.starts_with("api/") => ("api/*", RelaySize::Bytes(100 * 4096)),
            _ => ("unknown", RelaySize::Missing),
        };
        Self { name, limit }
    }

    /// A line update or socket message is one answer, including on replay.
    pub fn update(self, bytes: usize) {
        self.count(bytes);
        self.check(bytes);
    }

    fn count(self, bytes: usize) {
        let mut minute = MINUTE.lock().unwrap_or_else(|e| e.into_inner());
        let entry = minute.entry(self.name).or_default();
        entry.0 += 1;
        entry.1 += bytes as u64;
        drop(minute);
        #[cfg(debug_assertions)]
        if std::env::var_os("KUVO_TEST_ANSWERS").is_some() {
            eprintln!("relay-answer {} {bytes}", self.name);
        }
    }

    // A stream can exceed its allowance on every update. Only static route
    // names go here, and resetting the traffic totals mustn't reset the clock.
    fn should_warn(self, now: Instant) -> bool {
        static LAST: Mutex<BTreeMap<&'static str, Instant>> = Mutex::new(BTreeMap::new());
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last
            .get(self.name)
            .is_some_and(|at| now.saturating_duration_since(*at) < Duration::from_secs(60))
        {
            return false;
        }
        last.insert(self.name, now);
        true
    }

    fn check(self, bytes: usize) -> bool {
        match self.limit {
            RelaySize::File => return true,
            RelaySize::Bytes(n) if bytes <= n => return true,
            _ => {}
        }
        if self.should_warn(Instant::now()) {
            eprintln!("Relay answer {} bytes={bytes}", self.name);
        }
        debug_assert!(
            false,
            "Relay answer {} bytes={bytes}, declared {:?}",
            self.name, self.limit
        );
        false
    }

    pub fn measure(self, mut reply: Reply) -> Reply {
        let success = reply.status.is_success();
        // A request an older box doesn't recognise is an ordinary refusal.
        let answer = if success {
            self
        } else {
            Self {
                name: "refusal",
                limit: RelaySize::Bytes(32 * 1024),
            }
        };
        let kind = reply
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|s| s.to_str().ok())
            .unwrap_or("");
        let sse = kind.contains("event-stream");
        let lines = sse || kind.contains("ndjson");
        let mut total = 0usize;
        let mut checked = true;
        let mut line = 0usize;
        reply.body = reply
            .body
            .map_frame(move |frame| {
                if let Some(bytes) = frame.data_ref() {
                    answer.count(bytes.len());
                    // A logical update can straddle transport frames. Only
                    // lengths need to survive, even for a very long event.
                    if lines {
                        for part in bytes.split_inclusive(|b| *b == b'\n') {
                            total = total.saturating_add(part.len());
                            if checked {
                                checked = answer.check(total);
                            }
                            line = line.saturating_add(part.len());
                            if part.ends_with(b"\n") {
                                if !sse || line == 1 || (line == 2 && part.ends_with(b"\r\n")) {
                                    total = 0;
                                    checked = true;
                                }
                                line = 0;
                            }
                        }
                    } else {
                        total = total.saturating_add(bytes.len());
                        if checked {
                            checked = answer.check(total);
                        }
                    }
                }
                frame
            })
            .boxed_unsync();
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_noisy_stream_warns_once_per_minute_without_silencing_other_routes() {
        let start = Instant::now();
        let stream = Answer::route("GET", "kuvo/agents/api/event?session=a");
        let same = Answer::route("GET", "kuvo/agents/api/event?session=b");
        let other = Answer::route("GET", "kuvo/agents/api/event?models=1");
        assert!(stream.should_warn(start));
        for line in 1..3000 {
            assert!(!same.should_warn(start + Duration::from_millis(line * 20)));
        }
        assert!(other.should_warn(start + Duration::from_secs(59)));
        assert!(same.should_warn(start + Duration::from_secs(60)));
        assert!(!other.should_warn(start + Duration::from_secs(60)));
    }

    #[test]
    fn every_route_declares_what_it_can_send() {
        for route in kuvo_protocol::routes::ROUTES {
            assert_ne!(
                route.relay,
                RelaySize::Missing,
                "{} {}",
                route.method,
                route.path
            );
        }
        let answer = Answer::route("GET", "kuvo/sessions/private/open?find=secret");
        assert_eq!(answer.name, "kuvo/sessions/:session/open");
        for (query, kind) in [
            ("models=1", "models"),
            ("session=private", "conversation"),
            ("session=private&step=private&call=private", "step"),
            ("", "all"),
        ] {
            let answer = Answer::route("GET", &format!("kuvo/agents/api/event?{query}"));
            assert_eq!(answer.name, format!("kuvo/agents/api/event.{kind}"));
        }
    }

    #[test]
    #[should_panic(expected = "Relay answer")]
    #[cfg(debug_assertions)]
    fn an_undeclared_answer_fails() {
        Answer::route("GET", "kuvo/new/private?token=secret").update(1);
    }

    #[tokio::test]
    #[should_panic(expected = "Relay answer")]
    #[cfg(debug_assertions)]
    async fn splitting_an_event_does_not_hide_it() {
        let small = Answer {
            name: "test",
            limit: RelaySize::Bytes(10),
        };
        let reply = Reply::stream(
            http::StatusCode::OK,
            "text/event-stream",
            futures_util::stream::iter([Ok("data: 1\n\ndat".into()), Ok("a: 123\n\n".into())]),
        );
        small.measure(reply).body.collect().await.unwrap();
    }

    #[tokio::test]
    #[should_panic(expected = "Relay answer")]
    #[cfg(debug_assertions)]
    async fn splitting_a_large_answer_does_not_hide_it() {
        let small = Answer {
            name: "test",
            limit: RelaySize::Bytes(5),
        };
        let reply = Reply::stream(
            http::StatusCode::OK,
            "application/json",
            futures_util::stream::iter([Ok("abc".into()), Ok("def".into())]),
        );
        small.measure(reply).body.collect().await.unwrap();
    }
}
