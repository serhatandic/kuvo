//! A sign-in from the moment it's asked for. It's there at once, to follow and to give up, while its
//! agent's program is still loaded and started. It always ends: with its account signed in, by a
//! cancel, or with why it couldn't go on.

use std::{io, sync::Arc, time::Duration};

use futures_util::future::BoxFuture;
use tokio::{sync::watch, time::Instant};
use tokio_util::sync::CancellationToken;

use super::{Attempt, Mode, Page, Status};
use crate::{runtime::AdapterCall, why::Why};

/// How long an agent that runs may take to give its page. (What it loads first isn't in it: that has
/// its own end, once nothing moves.)
const PAGE_WITHIN: Duration = Duration::from_secs(90);
/// How long a cancelled start may finish starting, and a cancelled sign-in take to stop.
const STARTS_WITHIN: Duration = Duration::from_secs(1);
const STOPS_WITHIN: Duration = Duration::from_secs(10);

tokio::task_local! {
    static LOADING: watch::Sender<bool>;
}

/// `work` loads what an agent needs before it can start: said so while it does.
pub(crate) async fn loading<F: Future>(work: F) -> F::Output {
    struct Done(Option<watch::Sender<bool>>);
    impl Drop for Done {
        fn drop(&mut self) {
            if let Some(loading) = &self.0 { loading.send_replace(false); }
        }
    }
    let _done = Done(LOADING.try_with(Clone::clone).ok());
    if let Some(loading) = &_done.0 { loading.send_replace(true); }
    work.await
}

/// `work` a person waits for, given up by `cancel` only while it still loads: a key it's saving goes on.
pub(crate) async fn given_up_while_loading<T>(cancel: CancellationToken, work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    let (sender, mut loads) = watch::channel(false);
    let work = LOADING.scope(sender, kuvo_os::process::while_someone_waits(work));
    tokio::select! {
        done = work => done,
        () = async {
            cancel.cancelled().await;
            if loads.wait_for(|loads| *loads).await.is_err() { std::future::pending::<()>().await }
        } => Err(io::Error::new(io::ErrorKind::Interrupted, "It was started again.")),
    }
}

#[derive(Clone)]
enum Stands {
    Starting,
    Going(Arc<dyn Attempt>),
    /// `stopped`: why what it ran may still run.
    Over { status: Status, stopped: Option<String> },
}

pub(crate) struct Starting {
    name: &'static str,
    stands: watch::Receiver<Stands>,
    loads: watch::Receiver<bool>,
    cancel: CancellationToken,
}

/// Why its agent refused it, for whoever asked, where it did before it was answered.
pub(crate) type Refused = tokio::sync::oneshot::Receiver<io::Error>;

type Asked = BoxFuture<'static, io::Result<Arc<dyn Attempt>>>;

impl Starting {
    pub(crate) fn begin(name: &'static str, asked: Asked) -> (Arc<Self>, Refused) {
        Self::within(name, asked, PAGE_WITHIN)
    }

    fn within(name: &'static str, asked: Asked, page_within: Duration) -> (Arc<Self>, Refused) {
        let (tell, stands) = watch::channel(Stands::Starting);
        let (sender, loads) = watch::channel(false);
        let (refuse, refused) = tokio::sync::oneshot::channel();
        let cancel = CancellationToken::new();
        let drive = Drive { name, tell, loads: loads.clone(), cancel: cancel.clone(), page_within, refuse: Some(refuse) };
        let asked = LOADING.scope(sender, kuvo_os::process::while_someone_waits(asked));
        tokio::spawn(drive.run(asked));
        (Arc::new(Self { name, stands, loads, cancel }), refused)
    }

    /// Its page, once it's there. None where it's over without one.
    pub(crate) async fn paged(&self) -> Option<Page> {
        loop {
            match self.status() {
                Status::Pending { page } if page.url.is_empty() => tokio::time::sleep(Duration::from_millis(50)).await,
                Status::Pending { page } => return Some(page),
                _ => return None,
            }
        }
    }

    /// Once there's something to say of it: a page, a download it waits for, or its end.
    pub(crate) async fn shown(&self) {
        let mut loads = self.loads.clone();
        tokio::select! {
            _ = self.paged() => {}
            Ok(_) = loads.wait_for(|loads| *loads) => {}
        }
    }
}

struct Drive {
    name: &'static str,
    tell: watch::Sender<Stands>,
    loads: watch::Receiver<bool>,
    cancel: CancellationToken,
    page_within: Duration,
    refuse: Option<tokio::sync::oneshot::Sender<io::Error>>,
}

impl Drive {
    async fn run(mut self, asked: impl Future<Output = io::Result<Arc<dyn Attempt>>>) {
        let over = match self.start(asked).await {
            Ok(attempt) => {
                self.tell.send_replace(Stands::Going(attempt.clone()));
                self.follow(&*attempt).await
            }
            Err(status) => (status, None),
        };
        self.tell.send_replace(Stands::Over { status: over.0, stopped: over.1 });
    }

    async fn start(&mut self, asked: impl Future<Output = io::Result<Arc<dyn Attempt>>>) -> Result<Arc<dyn Attempt>, Status> {
        tokio::pin!(asked);
        let late = late(self.loads.clone(), self.page_within);
        let started = tokio::select! {
            started = &mut asked => started,
            () = late => return Err(self.failed(Why::NoPage)),
            () = self.cancel.cancelled() => {
                // One about to run is let run, to be stopped as its agent does it.
                let loads = *self.loads.borrow();
                let started = if loads { None } else { tokio::time::timeout(STARTS_WITHIN, asked).await.ok() };
                if let Some(Ok(attempt)) = started {
                    let _ = tokio::time::timeout(STOPS_WITHIN, attempt.cancel_and_wait()).await;
                }
                return Err(cancelled());
            }
        };
        started.map_err(|error| match Why::of(&error) {
            Some(why) => {
                eprintln!("{} couldn't start signing in: {error}", self.name);
                self.failed(why)
            }
            None => {
                let message = match error.kind() {
                    io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported => error.to_string(),
                    _ => "The sign-in couldn’t continue. Try again.".into(),
                };
                if let Some(refuse) = self.refuse.take() {
                    let _ = refuse.send(error);
                }
                Status::Failed { message, reason: None }
            }
        })
    }

    async fn follow(&self, attempt: &dyn Attempt) -> (Status, Option<String>) {
        let no_page = async {
            let end = Instant::now() + self.page_within;
            loop {
                match attempt.status() {
                    Status::Pending { page } if page.url.is_empty() && Instant::now() < end => tokio::time::sleep(Duration::from_millis(250)).await,
                    Status::Pending { page } if page.url.is_empty() => return,
                    _ => std::future::pending().await,
                }
            }
        };
        let why = tokio::select! {
            ended = attempt.terminal() => return (ended.unwrap_or_else(|_| Status::Failed {
                message: "The sign-in ended before it finished. Try again.".into(), reason: None,
            }), None),
            () = no_page => self.failed(Why::NoPage),
            () = self.cancel.cancelled() => cancelled(),
        };
        let stopped = match tokio::time::timeout(STOPS_WITHIN, attempt.cancel_and_wait()).await {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(_) => Some("it didn't stop in time".into()),
        };
        (why, stopped)
    }

    fn failed(&self, why: Why) -> Status {
        Status::Failed { message: why.sign_in_words(self.name), reason: Some(why) }
    }
}

/// Over once `within` has passed with nothing being loaded.
async fn late(mut loads: watch::Receiver<bool>, within: Duration) {
    loop {
        if loads.wait_for(|loads| !*loads).await.is_err() {
            return std::future::pending().await;
        }
        tokio::select! {
            () = tokio::time::sleep(within) => return,
            again = async { loads.wait_for(|loads| *loads).await.is_ok() } => if !again { return std::future::pending().await },
        }
    }
}

fn cancelled() -> Status {
    Status::Failed { message: "Cancelled.".into(), reason: None }
}

impl Attempt for Starting {
    fn status(&self) -> Status {
        let mut status = match &*self.stands.borrow() {
            Stands::Starting => Status::Pending { page: Page {
                url: String::new(), instructions: String::new(), mode: Mode::Auto, accepts_code: false, user_code: None, message: None,
            } },
            Stands::Going(attempt) => attempt.status(),
            Stands::Over { status, .. } => status.clone(),
        };
        if let Status::Pending { page } = &mut status && page.url.is_empty() {
            page.instructions = "The sign-in page opens in your browser when it’s ready.".into();
            page.message = Some(if *self.loads.borrow() {
                format!("Downloading what {} needs…", self.name)
            } else {
                format!("Waiting for {}’s page…", self.name)
            });
        }
        status
    }

    fn terminal(&self) -> AdapterCall<'_, Status> {
        let mut stands = self.stands.clone();
        Box::pin(async move {
            let over = stands.wait_for(|stands| matches!(stands, Stands::Over { .. })).await.map_err(io::Error::other)?;
            let Stands::Over { status, .. } = &*over else { unreachable!("waited for") };
            Ok(status.clone())
        })
    }

    fn submit_code(&self, code: String) -> AdapterCall<'_, ()> {
        let going = match &*self.stands.borrow() {
            Stands::Going(attempt) => Some(attempt.clone()),
            _ => None,
        };
        Box::pin(async move {
            match going {
                Some(attempt) => attempt.submit_code(code).await,
                None => Err(io::Error::new(io::ErrorKind::InvalidInput, "This sign-in isn’t ready for a code yet.")),
            }
        })
    }

    fn cancel(&self) {
        self.cancel.cancel();
    }

    fn cancel_and_wait(&self) -> AdapterCall<'_, ()> {
        self.cancel.cancel();
        let mut stands = self.stands.clone();
        Box::pin(async move {
            let over = stands.wait_for(|stands| matches!(stands, Stands::Over { .. })).await.map_err(io::Error::other)?;
            match &*over {
                Stands::Over { stopped: Some(why), .. } => Err(io::Error::other(why.clone())),
                _ => Ok(()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// An agent's own attempt: its page, when it has one, and whether it stops when asked.
    #[derive(Default)]
    struct Native {
        url: Mutex<String>,
        stops: bool,
        stopped: CancellationToken,
    }

    impl Attempt for Native {
        fn status(&self) -> Status {
            Status::Pending { page: Page {
                url: self.url.lock().unwrap().clone(), instructions: "Its own".into(), mode: Mode::Auto, accepts_code: false, user_code: None, message: None,
            } }
        }
        fn terminal(&self) -> AdapterCall<'_, Status> { Box::pin(std::future::pending()) }
        fn submit_code(&self, _: String) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
        fn cancel(&self) {}
        fn cancel_and_wait(&self) -> AdapterCall<'_, ()> {
            Box::pin(async {
                self.stopped.cancel();
                if !self.stops { std::future::pending::<()>().await }
                Ok(())
            })
        }
    }

    fn native(stops: bool) -> Arc<Native> {
        Arc::new(Native { stops, ..Native::default() })
    }

    fn page(status: Status) -> Page {
        match status {
            Status::Pending { page } => page,
            over => panic!("it's over: {over:?}"),
        }
    }

    fn reason(status: &Status) -> Option<Why> {
        match status {
            Status::Failed { reason, .. } => *reason,
            _ => panic!("it goes on: {status:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_download_is_said_and_never_counts_against_the_page() {
        let agent = native(true);
        let (attempt, _) = Starting::begin("Grok Build", {
            let agent = agent.clone();
            Box::pin(async move {
                loading(tokio::time::sleep(Duration::from_secs(3 * 3600))).await;
                Ok(agent as Arc<dyn Attempt>)
            })
        });
        // Whoever asked hears of it at once.
        tokio::time::timeout(Duration::from_secs(1), attempt.shown()).await.unwrap();
        let waits = page(attempt.status());
        assert_eq!((waits.url.as_str(), waits.message.as_deref()), ("", Some("Downloading what Grok Build needs…")));
        assert_eq!(waits.instructions, "The sign-in page opens in your browser when it’s ready.");
        tokio::time::sleep(Duration::from_secs(3 * 3600 + 30)).await;
        assert_eq!(page(attempt.status()).message.as_deref(), Some("Waiting for Grok Build’s page…"));
        *agent.url.lock().unwrap() = "https://example.invalid/page".into();
        let there = attempt.paged().await.unwrap();
        assert_eq!((there.url.as_str(), there.instructions.as_str(), there.message), ("https://example.invalid/page", "Its own", None));
        // With its page there, it waits for the person.
        tokio::time::sleep(Duration::from_secs(1200)).await;
        page(attempt.status());
        assert!(!agent.stopped.is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_person_has_half_an_hour_from_its_page_however_long_that_took() {
        let provider = crate::accounts::Provider::parse("cursor").unwrap();
        let method = super::super::Method {
            kind: kuvo_telemetry::catalog::SignInMethod::Browser,
            plan: kuvo_telemetry::catalog::Plan::Subscription,
        };
        let (start, minutes) = (Instant::now(), |minutes: u64| Duration::from_secs(minutes * 60));
        let mut kept = super::super::SignIns::default();
        let id = kept.track(provider.clone(), native(true), start, method).unwrap();
        kept.own_cancellation(&id, start);
        let mut at = |after| kept.status(&provider, &id, start + minutes(after));
        assert!(matches!(at(180), Some(Status::Pending { .. })), "a slow download runs out of no time");
        kept.begun(&id, Some(method), start + minutes(180));
        let mut at = |after| kept.status(&provider, &id, start + minutes(after));
        assert!(matches!(at(209), Some(Status::Pending { .. })));
        assert_eq!(at(210), Some(Status::Expired));
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_never_gives_its_page_ends_with_why_whether_it_starts_or_not() {
        let agent = native(false);
        for asked in [
            Box::pin(std::future::pending()) as Asked,
            Box::pin({ let agent = agent.clone(); async move { Ok(agent as Arc<dyn Attempt>) } }),
        ] {
            let (attempt, _) = Starting::begin("Grok Build", asked);
            let ended = tokio::time::timeout(Duration::from_secs(120), attempt.terminal()).await.expect("it always ends").unwrap();
            assert_eq!(reason(&ended), Some(Why::NoPage));
            assert_eq!(attempt.status(), ended);
        }
        assert!(agent.stopped.is_cancelled(), "what it ran is stopped");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancel_ends_it_at_every_moment() {
        struct Dropped(CancellationToken);
        impl Drop for Dropped { fn drop(&mut self) { self.0.cancel(); } }
        // While it loads: at once, with the download itself given up.
        let given_up = CancellationToken::new();
        let (attempt, _) = Starting::begin("Grok Build", {
            let dropped = Dropped(given_up.clone());
            Box::pin(async move {
                let _dropped = dropped;
                loading(std::future::pending::<()>()).await;
                unreachable!()
            })
        });
        attempt.shown().await;
        tokio::time::timeout(Duration::from_millis(100), attempt.cancel_and_wait()).await.unwrap().unwrap();
        assert!(given_up.is_cancelled());
        assert_eq!(reason(&attempt.status()), None);
        // While it starts: what starts within the second is stopped as its agent does it.
        let agent = native(true);
        let (attempt, _) = Starting::begin("Codex", {
            let agent = agent.clone();
            Box::pin(async move { tokio::time::sleep(Duration::from_millis(500)).await; Ok(agent as Arc<dyn Attempt>) })
        });
        tokio::time::timeout(Duration::from_secs(1), attempt.cancel_and_wait()).await.unwrap().unwrap();
        assert!(agent.stopped.is_cancelled());
        // With its page open, one that doesn't stop: over all the same, and said.
        let agent = native(false);
        *agent.url.lock().unwrap() = "https://example.invalid/page".into();
        let (attempt, _) = Starting::begin("Claude Code", Box::pin(async move { Ok(agent as Arc<dyn Attempt>) }));
        attempt.shown().await;
        let ended = tokio::time::timeout(Duration::from_secs(11), attempt.cancel_and_wait()).await.expect("it always ends");
        assert!(ended.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_reaches_whoever_asked_and_a_failed_download_its_status() {
        let (attempt, refused) = Starting::begin("Codex", Box::pin(async { Err(io::Error::new(io::ErrorKind::InvalidInput, "No such way.")) }));
        assert_eq!(refused.await.unwrap().to_string(), "No such way.");
        assert_eq!(attempt.status(), Status::Failed { message: "No such way.".into(), reason: None });
        let (attempt, mut refused) = Starting::begin("Grok Build", Box::pin(async { Err(Why::NoConnection.error("curl: (6)".to_owned())) }));
        assert_eq!(reason(&attempt.terminal().await.unwrap()), Some(Why::NoConnection));
        assert!(refused.try_recv().is_err());
    }
}
