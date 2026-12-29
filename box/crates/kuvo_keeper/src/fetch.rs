//! Downloads for updates: a release's signed record, its packs and the app's.
//!
//! Kuvo's releases have two addresses. GitHub's (`updater::RELEASES`) is asked first, always. The
//! second (`updater::SECOND_RELEASES`) has the same files under the same names, and is asked once per
//! download, only where GitHub can't be reached or has no such file: so a computer still
//! gets updates if they ever can't be there any more. It's asked while the next try at the first is
//! waited for, so a computer that's offline waits no longer for having two.
//!
//! Where a file came from says nothing about it. Whoever asked checks it against the signed release
//! as ever, and what the second address has counts only once it passes that check: anything else
//! there, or nothing at all, is as if there were no second address, and what's reported is the first's.
//!
//! Its connections trust the certificates Kuvo comes with and, beside them, the system's own: so a
//! network whose company looks into it, or a certificate authority from after this version, doesn't
//! keep a computer from its updates for good. What's downloaded is trusted for its signature alone.
//! Only updates connect so, never what talks to the relay or a Kuvo Account.

use std::{
    fs::File,
    io::{self, Seek as _, SeekFrom, Write},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kuvo_store::home::Home;
use rustls::pki_types::CertificateDer;
use tokio::{sync::watch, time::Instant};

/// How long a download waits, and for what.
#[derive(Clone, Copy)]
struct Pace {
    /// Before the second try, and before the third and last.
    waits: [Duration; 2],
    /// For a connection.
    connects: Duration,
    /// For the second address to begin its answer: no longer than the wait it's asked in.
    second: Duration,
    /// For the system's certificates to be read, once.
    certificates: Duration,
}

const PACE: Pace = Pace {
    waits: [Duration::from_secs(5), Duration::from_secs(20)],
    connects: Duration::from_secs(30),
    second: Duration::from_secs(20),
    certificates: Duration::from_secs(5),
};
/// How long a download may say nothing.
const SILENT: Duration = Duration::from_secs(60);
/// How long one try at a pack goes on for: long enough for the largest there can be on an ordinary
/// connection, and for today's on a very slow one.
pub(crate) const PACK: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub struct Fetcher {
    /// The releases' first address and their second, where there is one.
    addresses: Option<(String, String)>,
    connections: Arc<Connections>,
    pace: Pace,
}

impl Default for Fetcher {
    /// With no second address.
    fn default() -> Self {
        Self::new(None, PACE)
    }
}

impl Fetcher {
    /// For `home`, with the second address its releases have.
    pub fn of(home: &Home) -> Self {
        Self::new(crate::updater::releases(home).zip(crate::updater::second_releases(home)), PACE)
    }

    fn new(addresses: Option<(String, String)>, pace: Pace) -> Self {
        Self { addresses, connections: Arc::new(Connections::new(pace, systems)), pace }
    }

    /// Where a file of Kuvo's releases is at their second address: none for a file from elsewhere
    /// (a private channel's).
    pub(crate) fn second(&self, url: &str) -> Option<String> {
        let (first, second) = self.addresses.as_ref()?;
        kuvo_installed_app::releases::at_second(url, first, second)
            .filter(|there| crate::live_services::check_download(there).is_ok())
    }

    /// Whether the second address is asked now, once, for how the first `failed`: at once where it has
    /// no such file, else in the last wait (`wait`; none: no try at the first is left).
    pub(crate) fn asks_second(&self, failed: &reqwest::Error, wait: Option<Duration>) -> bool {
        missing(failed) && (failed.status().is_some() || wait != Some(self.pace.waits[0]))
    }

    pub(crate) fn waits(&self) -> impl Iterator<Item = Duration> + Send + use<> {
        self.pace.waits.into_iter()
    }

    /// How long the second address has to begin its answer.
    pub(crate) fn second_answers(&self) -> Duration {
        self.pace.second
    }

    pub(crate) async fn client(&self) -> reqwest::Client {
        self.connections.best().await
    }

    /// An address is given up on for now, as it `failed` so.
    pub(crate) fn gives_up(&self, failed: &reqwest::Error) {
        if failed.is_connect() {
            self.connections.read_again();
        }
    }

    /// `url`'s bytes. From the second address only those that are `right`.
    pub(crate) async fn bytes(
        &self,
        url: &str,
        max: u64,
        limit: Duration,
        right: impl Fn(&[u8]) -> bool + Send,
    ) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.save(url, max, limit, &mut bytes, move |bytes| right(bytes)).await?;
        Ok(bytes)
    }

    /// Puts what `url` has into `output`, from its start. From the second address only what's `right`.
    pub(crate) async fn save<O: Output>(
        &self,
        url: &str,
        max: u64,
        limit: Duration,
        output: &mut O,
        right: impl Fn(&mut O) -> bool + Send,
    ) -> io::Result<()> {
        crate::live_services::check_download(url)?;
        let client = self.client().await;
        let mut waits = self.waits();
        let mut second = self.second(url);
        loop {
            let failed = match once(client.get(url).timeout(limit), None, max, output).await {
                Err(Failure::Request(error)) => error,
                done => return done.map_err(Failure::into_io),
            };
            let wait = waits.next().filter(|_| again(&failed));
            let next = Instant::now() + wait.unwrap_or_default();
            if self.asks_second(&failed, wait)
                && let Some(there) = second.take()
            {
                match once(client.get(there).timeout(limit), Some(self.pace.second), max, output).await {
                    Ok(()) if right(output) => return Ok(()),
                    // (This computer's own trouble, like a full disk.)
                    Err(failure @ Failure::Local(_)) => return Err(failure.into_io()),
                    Err(Failure::Request(failed)) => self.gives_up(&failed),
                    _ => {}
                }
            }
            if wait.is_none() {
                self.gives_up(&failed);
                return Err(Failure::Request(failed).into_io());
            }
            tokio::time::sleep_until(next).await;
        }
    }
}

/// Whether a download that failed so is tried again.
fn again(error: &reqwest::Error) -> bool {
    error.status().map_or(!error.is_builder(), |status| {
        status.is_server_error()
            || matches!(
                status,
                reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
            )
    })
}

/// Whether the address couldn't be reached, or has no such file: not found, gone, or taken down for
/// legal reasons. An address that's there and answers with trouble of its own is waited for instead.
fn missing(error: &reqwest::Error) -> bool {
    error.status().map_or(!error.is_builder(), |status| matches!(status.as_u16(), 404 | 410 | 451))
}

/// What a download is put into, which a further try starts afresh.
pub(crate) trait Output: Write + Send {
    fn restart(&mut self) -> io::Result<()>;
}

impl Output for Vec<u8> {
    fn restart(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

impl Output for File {
    fn restart(&mut self) -> io::Result<()> {
        self.set_len(0)?;
        self.seek(SeekFrom::Start(0)).map(drop)
    }
}

enum Failure {
    Request(reqwest::Error),
    Local(io::Error),
    TooLarge,
    /// It didn't begin its answer in the time it had.
    Silent,
}

impl Failure {
    fn into_io(self) -> io::Error {
        match self {
            Self::Request(source) => io::Error::other(source),
            Self::Local(source) => source,
            Self::TooLarge => io::Error::other("It's larger than it should be."),
            Self::Silent => io::Error::new(io::ErrorKind::TimedOut, "It didn't answer in time."),
        }
    }
}

async fn once(
    request: reqwest::RequestBuilder,
    answers: Option<Duration>,
    max: u64,
    output: &mut impl Output,
) -> Result<(), Failure> {
    output.restart().map_err(Failure::Local)?;
    let mut response = begun(request, answers)
        .await
        .ok_or(Failure::Silent)?
        .and_then(reqwest::Response::error_for_status)
        .map_err(Failure::Request)?;
    let mut size = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(Failure::Request)? {
        size = size.saturating_add(chunk.len() as u64);
        if size > max {
            return Err(Failure::TooLarge);
        }
        output.write_all(&chunk).map_err(Failure::Local)?;
    }
    Ok(())
}

/// The beginning of an answer; none where it took longer than `answers`.
pub(crate) async fn begun(
    request: reqwest::RequestBuilder,
    answers: Option<Duration>,
) -> Option<reqwest::Result<reqwest::Response>> {
    match answers {
        Some(limit) => tokio::time::timeout(limit, request.send()).await.ok(),
        None => Some(request.send().await),
    }
}

/// The connections downloads are made over.
struct Connections {
    /// Trusts the certificates Kuvo comes with.
    own: reqwest::Client,
    /// The last time the system's were read. The first is at the first download.
    read: Mutex<Option<Read>>,
    pace: Pace,
    systems: fn() -> Vec<CertificateDer<'static>>,
}

/// The system's certificates being read, on a thread of its own: a system that never says them keeps
/// nothing waiting but a download that begins meanwhile, a moment.
#[derive(Clone)]
struct Read {
    until: Instant,
    /// Trusts them too, once they're read.
    both: watch::Receiver<Option<reqwest::Client>>,
    /// A download has gone by them.
    used: bool,
}

impl Connections {
    fn new(pace: Pace, systems: fn() -> Vec<CertificateDer<'static>>) -> Self {
        let own = builder(pace).build().expect("a client with the certificates Kuvo comes with");
        Self { own, read: Mutex::new(None), pace, systems }
    }

    async fn best(&self) -> reqwest::Client {
        let mut read = self.last().get_or_insert_with(|| self.reads()).clone();
        // (Read later than that, they count from the next download on.)
        let both = tokio::time::timeout_at(read.until, read.both.wait_for(Option::is_some)).await;
        let Some(both) = both.ok().and_then(Result::ok).and_then(|both| both.clone()) else { return self.own.clone() };
        if let Some(last) = &mut *self.last() {
            last.used = true;
        }
        both
    }

    /// The next download reads the system's certificates again: the updater runs for weeks, and one
    /// that's missing may have been added since, or the system wasn't ready to say them.
    fn read_again(&self) {
        // (Not one that isn't over, which may never be, nor one that came too late for this download.)
        self.last().take_if(|read| if read.both.borrow().is_some() { read.used } else { read.both.has_changed().is_err() });
    }

    fn last(&self) -> std::sync::MutexGuard<'_, Option<Read>> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reads(&self) -> Read {
        let (says, both) = watch::channel(None);
        let (pace, systems) = (self.pace, self.systems);
        // (Where it can't be started, `says` is gone, and nothing is waited for.)
        let _ = std::thread::Builder::new()
            .name("system-certificates".into())
            .spawn(move || says.send(trusting(pace, systems())));
        Read { until: Instant::now() + pace.certificates, both, used: false }
    }
}

fn builder(pace: Pace) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(pace.connects)
        .read_timeout(SILENT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            match crate::live_services::check_download(attempt.url().as_str()) {
                Ok(()) => reqwest::redirect::Policy::default().redirect(attempt),
                Err(error) => attempt.error(error),
            }
        }))
}

/// The certificates this system trusts; none where it can't say.
fn systems() -> Vec<CertificateDer<'static>> {
    rustls_native_certs::load_native_certs().certs
}

/// A client that trusts `certificates` beside those Kuvo comes with. (A system's list has some nobody
/// can read, which are passed over: one of them would refuse the client.)
fn trusting(pace: Pace, certificates: Vec<CertificateDer<'static>>) -> Option<reqwest::Client> {
    let mut readable = rustls::RootCertStore::empty();
    certificates
        .into_iter()
        .filter(|certificate| readable.add(certificate.clone()).is_ok())
        .filter_map(|certificate| reqwest::Certificate::from_der(&certificate).ok())
        .fold(builder(pace), reqwest::ClientBuilder::add_root_certificate)
        .build()
        .ok()
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead as _, BufReader, Write as _},
        net::TcpListener,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use kuvo_store::home::Home;
    use serde_json::{Value, json};

    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};

    use super::{Connections, Fetcher, Instant, Pace, Read, builder, watch};
    use crate::fleet::Candidate;

    const FEED: &str = "latest/download/boxes-current.json";
    const QUICK: Pace = Pace {
        waits: [Duration::from_millis(200), Duration::from_secs(1)],
        connects: Duration::from_secs(5),
        second: Duration::from_secs(1),
        certificates: Duration::from_secs(1),
    };

    const LIMIT: Duration = Duration::from_secs(1);
    const LONG: Duration = Duration::from_secs(30);

    fn key(byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[byte; 32])
    }

    fn keys() -> Vec<String> {
        vec![STANDARD.encode(key(7).verifying_key().as_bytes())]
    }

    fn signed(body: &Value, by: &SigningKey) -> Vec<u8> {
        let manifest = serde_json::to_vec(body).unwrap();
        let mut message = b"kuvo-box v1\n".to_vec();
        message.extend_from_slice(&manifest);
        json!({
            "key": STANDARD.encode(by.verifying_key().as_bytes()),
            "manifest": STANDARD.encode(&manifest),
            "signature": STANDARD.encode(by.sign(&message).to_bytes()),
        })
        .to_string()
        .into_bytes()
    }

    fn release(version: &str, pack: &str, bytes: &[u8]) -> Value {
        let here = crate::manifest::local_target().unwrap();
        let pack = json!({"url": pack, "sha256": crate::manifest::sha256(bytes)});
        json!({"kuvo": "box/1", "version": version, "spreads": true, "launch": "rust",
            "switchAt": "2026-01-01T00:00:00Z", "pack": pack, "packs": {here: pack}})
    }

    /// How an address answers.
    #[derive(Clone)]
    enum Answers {
        /// With these files, and "not found" for any other.
        Files(Vec<(&'static str, Vec<u8>)>),
        Status(u16),
        Redirect(String),
        /// It takes the connection and says nothing.
        Nothing,
        /// The beginning of a file, and no more.
        Half,
    }

    #[tokio::test]
    async fn a_local_feed_can_only_redirect_to_an_allowed_download() {
        let (server, _) = stand_in(has(b"right"));
        let (local, _) = stand_in(Answers::Redirect(format!("{server}/{FEED}")));
        let client = builder(QUICK).build().unwrap();
        assert_eq!(client.get(local).send().await.unwrap().text().await.unwrap(), "right");
        let (blocked, _) = stand_in(Answers::Redirect(format!("{}/{FEED}", crate::updater::SECOND_RELEASES)));
        assert!(client.get(blocked).send().await.unwrap_err().is_redirect());
    }

    /// One of the releases' addresses, stood in on this computer, and the paths it's asked for.
    fn stand_in(answers: Answers) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/releases", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = asked.clone();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = request.read_line(&mut line);
                let mut header = String::new();
                while request.read_line(&mut header).is_ok_and(|read| read > 2) {
                    header.clear();
                }
                let path = line.split(' ').nth(1).unwrap_or_default().trim_start_matches("/releases/").to_owned();
                let with = |status: u16, body: &[u8]| {
                    [format!("HTTP/1.1 {status} Said\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes(), body].concat()
                };
                let answer = match &answers {
                    Answers::Files(files) => files.iter().find(|(name, _)| *name == path).map_or_else(|| with(404, b""), |(_, body)| with(200, body)),
                    Answers::Status(status) => with(*status, b""),
                    Answers::Redirect(to) => format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
                    Answers::Nothing => {
                        noted.lock().unwrap().push(path);
                        held.push(stream);
                        continue;
                    }
                    Answers::Half => b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\nhalf".to_vec(),
                };
                noted.lock().unwrap().push(path);
                let _ = stream.write_all(&answer);
            }
        });
        (address, asked)
    }

    /// An address nothing answers at.
    fn nobody() -> String {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/releases", closed.local_addr().unwrap())
    }

    fn fetcher(first: &str, second: &str) -> Fetcher {
        connecting(Some((first.into(), second.into())), Connections::new(QUICK, Vec::new))
    }

    fn connecting(addresses: Option<(String, String)>, connections: Connections) -> Fetcher {
        Fetcher { addresses, connections: Arc::new(connections), pace: QUICK }
    }

    async fn asks(fetcher: &Fetcher, first: &str, limit: Duration) -> std::io::Result<Vec<u8>> {
        fetcher.bytes(&format!("{first}/{FEED}"), 1_000_000, limit, |bytes| bytes == b"right").await
    }

    fn has(body: &[u8]) -> Answers {
        Answers::Files(vec![(FEED, body.to_vec())])
    }

    #[tokio::test]
    async fn the_second_address_is_asked_only_where_the_first_cant_be_reached_or_has_no_such_file() {
        // It's there, whatever it says: the second isn't asked.
        for (answers, says) in [(has(b"anything"), None), (Answers::Status(403), Some(403)), (Answers::Status(503), Some(503))] {
            let ((first, _), (second, second_asked)) = (stand_in(answers), stand_in(has(b"right")));
            let done = asks(&fetcher(&first, &second), &first, LIMIT).await;
            match says {
                None => assert_eq!(done.unwrap(), b"anything"),
                Some(status) => assert!(done.unwrap_err().get_ref().unwrap().to_string().contains(&status.to_string())),
            }
            assert!(second_asked.lock().unwrap().is_empty());
        }
        // It has no such file; it doesn't answer; it breaks off; nothing is there.
        for (answers, tries) in [(Answers::Files(Vec::new()), 1), (Answers::Status(410), 1), (Answers::Status(451), 1), (Answers::Nothing, 2), (Answers::Half, 2)] {
            let ((first, first_asked), (second, second_asked)) = (stand_in(answers), stand_in(has(b"right")));
            assert_eq!(asks(&fetcher(&first, &second), &first, LIMIT).await.unwrap(), b"right");
            assert_eq!(first_asked.lock().unwrap().len(), tries);
            assert_eq!(*second_asked.lock().unwrap(), [FEED]);
        }
        let (first, (second, _)) = (nobody(), stand_in(has(b"right")));
        assert_eq!(asks(&fetcher(&first, &second), &first, LIMIT).await.unwrap(), b"right");
    }

    /// Whatever the second address lacks, what's said is what the first said, and nobody waits longer.
    #[tokio::test]
    async fn a_second_address_with_nothing_right_is_as_if_there_were_none() {
        let seconds = || [nobody(), stand_in(Answers::Files(Vec::new())).0, stand_in(has(b"a page of another's")).0,
            stand_in(Answers::Nothing).0, stand_in(Answers::Half).0, stand_in(Answers::Status(500)).0];
        for second in seconds() {
            let (first, asked) = stand_in(Answers::Files(Vec::new()));
            let error = asks(&fetcher(&first, &second), &first, LONG).await.unwrap_err();
            assert_eq!(crate::fleet::release_error_message(&error), "It answered 404.", "{second}");
            assert_eq!(asked.lock().unwrap().len(), 1);
        }
        // Offline: neither can be reached. As many tries at the first, and the waits between them, as without.
        for second in seconds() {
            let (first, asked) = stand_in(Answers::Half);
            let began = std::time::Instant::now();
            let error = asks(&fetcher(&first, &second), &first, LONG).await.unwrap_err();
            let took = began.elapsed();
            assert!(error.get_ref().unwrap().is::<reqwest::Error>(), "the first's own: {error}");
            assert_eq!(asked.lock().unwrap().len(), 3);
            assert!(took < Duration::from_millis(1200 + 900), "{second} took {took:?}, with 1.2 s of waits");
        }
    }

    /// As at release: nothing on the internet has the second address's name yet.
    #[tokio::test]
    async fn a_second_address_whose_name_doesnt_exist_costs_no_wait_and_says_nothing() {
        struct NoName(Arc<Mutex<Vec<String>>>);
        impl reqwest::dns::Resolve for NoName {
            fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
                self.0.lock().unwrap().push(name.as_str().into());
                Box::pin(async { Err(std::io::Error::other("failed to lookup address information: nodename nor servname provided, or not known").into()) })
            }
        }
        let looked_up = Arc::new(Mutex::new(Vec::new()));
        let (first, _) = stand_in(Answers::Files(Vec::new()));
        let connections = Connections::new(QUICK, Vec::new);
        let client = builder(QUICK).dns_resolver(Arc::new(NoName(looked_up.clone()))).build().unwrap();
        *connections.last() = Some(Read { until: Instant::now(), both: watch::channel(Some(client)).1, used: false });
        let fetcher = connecting(Some((first.clone(), "https://updates.example/releases".into())), connections);
        let began = std::time::Instant::now();
        assert!(fetcher.check(&format!("{first}/{FEED}"), &keys()).await.unwrap().is_none(), "no release there, as before");
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        assert_eq!(*looked_up.lock().unwrap(), ["updates.example"]);
    }

    /// The newest release a computer that knows of 0.8.1 finds.
    async fn newest(first: &str, second: Answers) -> std::io::Result<Option<String>> {
        let (second, _) = stand_in(second);
        let found = fetcher(first, &second).check_newest(&format!("{first}/{FEED}"), &keys(), Some("0.8.1")).await?;
        Ok(found.map(|found| found.version().to_owned()))
    }

    #[tokio::test]
    async fn a_feed_must_reach_the_version_already_seen_on_either_address() {
        let at = |v| has(&signed(&release(v, "https://example.invalid/p.tar.gz", b"pack"), &key(7)));
        let (old, _) = stand_in(at("0.8.0"));
        let empty = Answers::Files(Vec::new());
        assert_eq!(newest(&old, empty.clone()).await.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        let (missing, _) = stand_in(empty.clone());
        assert_eq!(newest(&missing, at("0.8.0")).await.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(newest(&nobody(), at("0.8.0")).await.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        for version in ["0.8.1", "0.8.2"] {
            let (first, _) = stand_in(at(version));
            assert_eq!(newest(&first, empty.clone()).await.unwrap().as_deref(), Some(version));
        }
        // A first lookup without any version still admits an empty channel.
        assert!(fetcher(&missing, &missing).check(&format!("{missing}/{FEED}"), &keys()).await.unwrap().is_none());
        let gateway = "latest/download/boxes.json";
        let (frozen, _) = stand_in(Answers::Files(vec![(gateway, signed(&release("0.8.0", "https://example.invalid/p.tar.gz", b"pack"), &key(7)))]));
        for version in ["0.7.2", "0.8.0"] {
            assert_eq!(fetcher(&frozen, &missing).check_newest(&format!("{frozen}/{gateway}"), &keys(), Some(version)).await.unwrap().unwrap().version(), "0.8.0");
        }
    }

    #[tokio::test]
    async fn only_a_signed_release_no_older_than_whats_known_counts_from_the_second_address() {
        let at = |version: &str, by: u8| has(&signed(&release(version, "https://example.invalid/p.tar.gz", b"pack"), &key(by)));
        let (empty, _) = stand_in(Answers::Files(Vec::new()));
        let gone = nobody();
        for version in ["0.8.1", "0.8.2"] {
            assert_eq!(newest(&empty, at(version, 7)).await.unwrap().as_deref(), Some(version));
            assert_eq!(newest(&gone, at(version, 7)).await.unwrap().as_deref(), Some(version));
        }
        for wrong in [at("0.8.2", 9), has(b"{}"), has(b"<html>")] {
            assert_eq!(newest(&empty, wrong.clone()).await.unwrap(), None);
            // Never "up to date", as the first can't be reached.
            assert!(newest(&gone, wrong).await.unwrap_err().get_ref().unwrap().is::<reqwest::Error>());
        }
        // The first's own is judged as ever: a wrong signature there is said.
        let (forged, _) = stand_in(at("0.8.2", 9));
        assert_eq!(newest(&forged, at("0.8.2", 7)).await.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    }

    /// A pack is checked against the signed release that names it, wherever each of them came from.
    #[tokio::test]
    async fn a_pack_from_the_second_address_is_the_one_its_release_names() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        let name = "download/v0.8.2/box.tar.gz";
        let first = |files| async move {
            let (first, _) = stand_in(files);
            let named = signed(&release("0.8.2", &format!("{first}/{name}"), b"the pack"), &key(7));
            (Candidate::verify(String::from_utf8(named).unwrap(), &keys()).unwrap(), first)
        };
        let got = |mut file: std::fs::File| {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes).unwrap();
            bytes
        };
        for answers in [Answers::Files(Vec::new()), Answers::Half] {
            let (candidate, first) = first(answers).await;
            let (second, _) = stand_in(Answers::Files(vec![(name, b"the pack".to_vec())]));
            let fetcher = fetcher(&first, &second);
            assert_eq!(got(candidate.archive(&home, &keys(), &fetcher).await.unwrap()), b"the pack");
        }
        let (candidate, first) = first(Answers::Files(Vec::new())).await;
        let (second, _) = stand_in(Answers::Files(vec![(name, b"another pack".to_vec())]));
        let fetcher = fetcher(&first, &second);
        let error = candidate.archive(&home, &keys(), &fetcher).await.map(drop).unwrap_err();
        assert_eq!(crate::fleet::release_error_message(&error), "It answered 404.", "the first's, not a damaged pack");
    }

    /// What's sent to a computer over SSH, downloaded or from the release that's here.
    #[tokio::test]
    async fn an_installers_media_has_the_whole_pack() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        let (first, _) = stand_in(Answers::Files(vec![("download/v0.8.2/box.tar.gz", b"the pack".to_vec())]));
        let named = signed(&release("0.8.2", &format!("{first}/download/v0.8.2/box.tar.gz"), b"the pack"), &key(7));
        let candidate = Candidate::verify(String::from_utf8(named.clone()).unwrap(), &keys()).unwrap();
        let has = async |fetcher: Fetcher| {
            let media = candidate.installer_media(&home, crate::manifest::local_target().unwrap(), &fetcher).await.unwrap();
            let mut archive = tar::Archive::new(media.archive);
            let mut files = std::collections::BTreeMap::new();
            for entry in archive.entries().unwrap() {
                let mut entry = entry.unwrap();
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                files.insert(entry.path().unwrap().to_str().unwrap().to_owned(), bytes);
            }
            assert_eq!(files.keys().collect::<Vec<_>>(), ["box.tar.gz", "boxes.json", "kuvo-install"]);
            assert_eq!((&files["box.tar.gz"][..], &files["boxes.json"]), (&b"the pack"[..], &named));
        };
        has(fetcher(&first, &nobody())).await;
        let kept = candidate.local().unwrap().target().unwrap().folder(home.root());
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("pack"), b"the pack").unwrap();
        has(fetcher(&nobody(), &nobody())).await;
    }

    /// (Before 0.8.0-beta.105 a pack over 100 MB was refused, whatever its release said.)
    #[tokio::test]
    async fn a_pack_is_downloaded_as_large_as_its_release_says_and_no_larger() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        let (name, large) = ("download/v0.8.2/box.tar.gz", vec![7; 100_000_001]);
        let (first, _) = stand_in(Answers::Files(vec![(name, large.clone())]));
        let fetcher = fetcher(&first, &nobody());
        let naming = |size: Option<u64>| {
            let mut release = release("0.8.2", &format!("{first}/{name}"), &large);
            if let Some(size) = size {
                release["packs"][crate::manifest::local_target().unwrap()]["size"] = size.into();
            }
            Candidate::verify(String::from_utf8(signed(&release, &key(7))).unwrap(), &keys()).unwrap()
        };
        for size in [Some(100_000_001), None] {
            let pack = naming(size).archive(&home, &keys(), &fetcher).await.unwrap();
            assert_eq!(pack.metadata().unwrap().len(), 100_000_001);
        }
        let refused = naming(Some(100_000_000)).archive(&home, &keys(), &fetcher).await.unwrap_err();
        assert_eq!(refused.to_string(), "It's larger than it should be.");
    }

    /// A feed whose certificate comes from an authority only the system knows: a company's.
    async fn companys_feed() -> String {
        const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../kuvo_services/src/marketplace/test-tls/");
        let config = rustls::ServerConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_file(format!("{FOLDER}leaf.pem")).unwrap()],
                PrivateKeyDer::from_pem_file(format!("{FOLDER}leaf.key")).unwrap(),
            )
            .unwrap();
        let accepts = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("https://localhost:{}/releases/{FEED}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            while let Ok((stream, _)) = listener.accept().await {
                let accepts = accepts.clone();
                tokio::spawn(async move {
                    let Ok(mut stream) = accepts.accept(stream).await else { return };
                    let _ = stream.read(&mut [0; 4096]).await;
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nright").await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        address
    }

    fn companys() -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(include_bytes!("../../kuvo_services/src/marketplace/test-tls/ca.pem")).unwrap()
    }

    #[tokio::test]
    async fn updates_trust_the_systems_certificates_beside_kuvos_own() {
        let feed = companys_feed().await;
        let gets = |systems| {
            let (fetcher, feed) = (connecting(None, Connections::new(QUICK, systems)), feed.clone());
            async move { fetcher.bytes(&feed, 100, LIMIT, |_| true).await }
        };
        // Beside one nobody can read, which a system's list can have.
        assert_eq!(gets(|| vec![CertificateDer::from(b"not one".to_vec()), companys()]).await.unwrap(), b"right");
        // The system trusts it not, or says nothing: refused, as before.
        assert!(gets(Vec::new).await.is_err());
        assert!(gets(|| panic!("the system's list can't be read")).await.is_err());
    }

    /// The updater runs for weeks: a certificate that comes meanwhile counts from the next check on.
    #[tokio::test]
    async fn a_certificate_added_since_counts_from_the_next_check_on() {
        static READS: AtomicUsize = AtomicUsize::new(0);
        let feed = companys_feed().await;
        let fetcher = connecting(None, Connections::new(QUICK, || match READS.fetch_add(1, Ordering::SeqCst) {
            0 => Vec::new(),
            1 => panic!("the system's list can't be read"),
            _ => vec![companys()],
        }));
        for reads in 1..3 {
            assert!(fetcher.bytes(&feed, 100, LIMIT, |_| true).await.is_err());
            assert_eq!(READS.load(Ordering::SeqCst), reads, "once a check");
        }
        for _ in 0..2 {
            assert_eq!(fetcher.bytes(&feed, 100, LIMIT, |_| true).await.unwrap(), b"right");
        }
        assert_eq!(READS.load(Ordering::SeqCst), 3, "not again while they do");
    }

    /// So does one that only the second address needs, though the first has the last word.
    #[tokio::test]
    async fn a_certificate_the_second_address_needs_counts_from_the_next_check_on_too() {
        static READS: AtomicUsize = AtomicUsize::new(0);
        let feed = companys_feed().await;
        let (first, _) = stand_in(Answers::Files(Vec::new()));
        let connections = Connections::new(QUICK, || if READS.fetch_add(1, Ordering::SeqCst) == 0 { Vec::new() } else { vec![companys()] });
        let fetcher = connecting(Some((first.clone(), feed.strip_suffix(&format!("/{FEED}")).unwrap().into())), connections);
        assert!(asks(&fetcher, &first, LIMIT).await.is_err());
        assert_eq!(asks(&fetcher, &first, LIMIT).await.unwrap(), b"right");
    }

    /// A system that takes long to say its certificates holds the first download up a moment, no other,
    /// and none for good: they count once they're there.
    #[tokio::test]
    async fn a_system_slow_to_say_its_certificates_holds_no_update_up() {
        let (address, _) = stand_in(has(b"right"));
        let fetcher = connecting(None, Connections::new(QUICK, || {
            std::thread::sleep(Duration::from_secs(3));
            vec![companys()]
        }));
        let began = std::time::Instant::now();
        for _ in 0..3 {
            assert_eq!(asks(&fetcher, &address, LONG).await.unwrap(), b"right");
        }
        assert!(began.elapsed() < Duration::from_millis(2900), "{:?}", began.elapsed());
        let feed = companys_feed().await;
        let mut got = Err(std::io::Error::other("not asked"));
        while got.is_err() && began.elapsed() < Duration::from_secs(20) {
            got = fetcher.bytes(&feed, 100, LIMIT, |_| true).await;
        }
        assert_eq!(got.unwrap(), b"right");
    }

    /// What this computer itself says, and how long that takes (printed: --nocapture).
    #[tokio::test]
    async fn this_systems_certificates_can_be_read() {
        let began = std::time::Instant::now();
        let found = super::systems();
        eprintln!("{} certificates read in {:?}", found.len(), began.elapsed());
        let began = std::time::Instant::now();
        assert!(super::trusting(QUICK, found).is_some());
        eprintln!("a client with them in {:?}", began.elapsed());
        Fetcher::default().client().await;
    }

    #[test]
    fn a_tests_home_never_asks_the_real_second_address() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        let feed = format!("{}/{FEED}", crate::updater::RELEASES);
        assert_eq!(Fetcher::of(&home).second(&feed), None);
        assert_eq!(Fetcher::default().second(&feed), None);
    }
}
