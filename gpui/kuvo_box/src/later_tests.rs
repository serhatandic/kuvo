//! The app's own lists read from a computer whose Kuvo is later than it: what was added is left
//! out, and every row it can read stays.
use std::sync::Arc;

use kuvo_protocol::later_cases::{Added, answer_of, cases, sample};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::client::read_value;
use crate::transport::{Closer, Request, Response, Stream, Transport};
use crate::{BoxClient, Result};

/// What an answer says beside what was added: a computer says more than its schema makes it, and the
/// app counts on some of that; but a settings page has far too much to say for each.
#[derive(Clone, Copy, PartialEq)]
enum Beside {
    All,
    Little,
}

/// Reads every answer of `path` with something added as `read` does, and counts its rows (`rows`).
fn reads<T>(path: &str, beside: Beside, read: impl Fn(&Value) -> Result<T>, rows: impl Fn(&T) -> usize) {
    let shape = answer_of("GET", path.split('?').next().unwrap());
    let whole = sample(shape, true);
    if let Err(error) = read(&whole) {
        panic!("{path}: {error}\n{whole}");
    }
    let mut wrong = Vec::new();
    cases(shape, beside == Beside::All, &mut |case| {
        if case.added == Added::Alternative && case.steps.is_empty() {
            return; // Another answer altogether: nothing of it is known.
        }
        let count = |said: &Value| read(said).map(|read| rows(&read)).map_err(|error| error.to_string());
        match (count(&case.good), count(&case.later)) {
            // (Beside the row it's in, where that row can't be read without it.)
            (Ok(now), Ok(later)) if later == now || case.added != Added::Field && later + 1 == now => {
                if later < now {
                    println!("{path}: a row without {:?}", case.steps);
                }
            }
            said => wrong.push(format!("{:?} {:?}: {said:?}", case.added, case.steps)),
        }
    });
    assert!(wrong.is_empty(), "{path}\n{}", wrong.join("\n"));
}

fn answered<T: DeserializeOwned>(path: &str, rows: impl Fn(&T) -> usize) {
    let request = Request::get(path);
    let beside = if path.starts_with("kuvo/settings") { Beside::Little } else { Beside::All };
    reads(path, beside, |said| read_value::<T>(&request, said), rows);
}

/// `path` and its followed route.
fn followed<T: DeserializeOwned>(path: &str, rows: impl Fn(&T) -> usize) {
    answered(path, &rows);
    answered(&format!("{path}/events"), rows);
}

/// A computer that answers everything with one thing.
struct Says(Vec<u8>);

impl Transport for Says {
    fn send(&self, _: &Request) -> Result<Response> {
        Ok(Response { status: 200, content_type: Some("application/json".into()), body: self.0.clone() })
    }
    fn open(&self, _: &Request, _: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        unreachable!()
    }
    fn streams(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "a later computer".into()
    }
}

fn says(said: &Value) -> BoxClient {
    BoxClient::over(Arc::new(Says(serde_json::to_vec(said).unwrap())))
}

#[test]
fn the_session_lists_keep_every_row_they_can_read() {
    use crate::sessions::{Line, MERGED_SESSIONS_ROUTE, Page};
    let rows = |line: &Line| line.sessions.len() + line.projects.len() + line.needs_you.len() + line.archived_groups.len() + line.unread_sessions.len();
    followed::<Line>("kuvo/sessions/list", rows);
    answered::<Line>(MERGED_SESSIONS_ROUTE, rows);
    answered::<Page>("kuvo/sessions/page", |_| 0);
}

#[test]
fn the_lists_of_bots_computers_and_work_keep_every_row_they_can_read() {
    reads("kuvo/bots", Beside::All, |said| says(said).bots_said(), |said| said.bots.len());
    reads("kuvo/bots", Beside::All, |said| says(said).bots(), Vec::len);
    followed::<crate::areas::Computers>("kuvo/computers", |said| said.computers.len());
    reads("kuvo/work-queue", Beside::All, |said| says(said).work_queue_narrowed(&Default::default()), |said| said.items.len() + said.owners.len() + said.labels.len());
    followed::<crate::groups::Groups>("kuvo/groups", |said| said.groups.len());
    for path in ["kuvo/group_chats", "kuvo/group_chats/stream"] {
        answered::<crate::group_chats::GroupChatList>(path, |said| said.group_chats.len());
    }
}

#[test]
fn what_a_conversation_shows_beside_its_messages_is_read() {
    followed::<crate::asks::Asks>("kuvo/sessions/ses_a/asks", |said| said.asks.len());
    followed::<crate::queue::Queue>("kuvo/sessions/ses_a/queue", |_| 0);
    followed::<crate::background::Background>("kuvo/work/background/ses_a", |_| 0);
    followed::<crate::subagents::Subagents>("kuvo/work/subagents/ses_a", |_| 0);
    followed::<crate::side_chats::SideChats>("kuvo/sessions/ses_a/sides", |_| 0);
    followed::<crate::wakes::Schedule>("kuvo/wakes/ses_a", |_| 0);
}

#[test]
fn the_other_pages_are_read() {
    use crate::settings_pages::{Page, Tab};
    followed::<Page>("kuvo/settings/general", |_| 0);
    followed::<Tab>("kuvo/settings/tabs/general", |_| 0);
    followed::<crate::moves::Moves>("kuvo/moves", |_| 0);
    followed::<crate::notices::Told>("kuvo/notices", |_| 0);
    answered::<crate::library::Library>("kuvo/library", |_| 0);
    answered::<crate::setup::SetupView>("kuvo/setup", |_| 0);
    answered::<crate::BoxInfo>("kuvo/info", |_| 0);
}
