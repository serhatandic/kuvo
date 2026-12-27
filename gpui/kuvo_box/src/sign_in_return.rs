//! The browser is on this computer, even when the sign-in belongs to a box elsewhere. Only the
//! connection layer can listen where that browser returns; the owning box still checks and takes
//! the return using its existing checked route. No credentials are read from an agent's store.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};

use kuvo_protocol::sign_in_return::{callback_of, is_return};
use crate::BoxClient;

const LIFETIME: Duration = Duration::from_secs(5 * 60);
const REQUEST_LIMIT: usize = 8192;

/// Whether this computer is waiting for a sign-in page's return, to pass it on to the computer
/// being signed in: what a sign-in dialog needs to know whether it finishes by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserReturn {
    /// Listening (or already passed on): the page finishes the sign-in by itself.
    Waiting,
    /// Another program on this computer holds the port the page returns to.
    PortBusy(u16),
    /// This computer couldn't listen for the page.
    CantListen,
    /// It stopped waiting after five minutes.
    TimedOut,
    /// The page came back, but the computer being signed in didn't take it.
    NotTaken,
}

impl BrowserReturn {
    pub fn finishes_by_itself(self) -> bool {
        self == BrowserReturn::Waiting
    }
}

#[derive(Default)]
pub(crate) struct Forwarding(Mutex<HashMap<String, Armed>>);

struct Armed {
    page: String,
    cancel: Arc<AtomicBool>,
    until: Instant,
    listener: Arc<Mutex<Option<TcpListener>>>,
    state: Arc<Mutex<BrowserReturn>>,
}

impl Armed {
    fn state(&self) -> BrowserReturn {
        let state = *self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state == BrowserReturn::Waiting && self.until <= Instant::now() { BrowserReturn::TimedOut } else { state }
    }
}

impl Armed {
    fn close(&self) {
        self.cancel.store(true, Ordering::Release);
        self.listener.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

impl Drop for Armed {
    fn drop(&mut self) { self.close(); }
}

impl BoxClient {
    /// Listens for a sign-in page's return on this computer, for a box elsewhere; how that stands.
    /// Nothing for this computer's own box, whose sign-in listens for itself.
    pub(crate) fn arm_sign_in_return(&self, key: String, page: &str, forward: impl Fn(&str) -> bool + Send + 'static) -> Option<BrowserReturn> {
        (!self.here()).then(|| self.sign_in_returns.arm(key, page, LIFETIME, forward))
    }

    pub(crate) fn stop_missing_sign_in_returns(&self, prefix: &str, active: impl Fn(&str) -> bool) {
        self.sign_in_returns.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|key, _| !key.starts_with(prefix) || active(key));
    }

    /// How this computer's wait for a sign-in page's return stands. Nothing where it isn't waited for.
    pub(crate) fn sign_in_return(&self, key: &str) -> Option<BrowserReturn> {
        self.sign_in_returns.0.lock().unwrap_or_else(|e| e.into_inner()).get(key).map(Armed::state)
    }

    pub(crate) fn close_sign_in_return(&self, key: &str) {
        if let Some(armed) = self.sign_in_returns.0.lock().unwrap_or_else(|e| e.into_inner()).get(key) { armed.close(); }
    }

    pub(crate) fn stop_sign_in_return(&self, key: &str) {
        self.sign_in_returns.0.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }
}

impl Forwarding {
    fn arm(&self, key: String, page: &str, lifetime: Duration, forward: impl Fn(&str) -> bool + Send + 'static) -> BrowserReturn {
        let Some((callback, state)) = callback_of(page) else { return BrowserReturn::CantListen };
        if !matches!(callback.host_str(), Some("127.0.0.1" | "localhost")) { return BrowserReturn::CantListen; }
        let Some(port) = callback.port() else { return BrowserReturn::CantListen };
        let mut armed = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = armed.get(&key).filter(|old| old.page == page) { return old.state(); }
        // Keep an expired attempt's marker until the box's sign-in itself could have expired;
        // status polling must not re-arm the same attempt after our shorter browser timeout.
        let now = Instant::now();
        armed.retain(|_, old| old.until + Duration::from_secs(30 * 60) > now);
        let until = armed.get(&key).map_or(now + lifetime, |old| old.until);
        if until < now { return BrowserReturn::TimedOut; }
        armed.remove(&key);
        let cancel = Arc::new(AtomicBool::new(false));
        // A port held by another program is never taken over. The ordinary paste remains available.
        let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => listener,
            Err(error) => {
                let refused = if error.kind() == std::io::ErrorKind::AddrInUse { BrowserReturn::PortBusy(port) } else { BrowserReturn::CantListen };
                // Do not take over a busy port later during this same sign-in.
                armed.insert(key, Armed { page: page.into(), cancel, until, listener: Arc::default(), state: Arc::new(Mutex::new(refused)) });
                return refused;
            }
        };
        if listener.set_nonblocking(true).is_err() { return BrowserReturn::CantListen; }
        let stopped = cancel.clone();
        let listener = Arc::new(Mutex::new(Some(listener)));
        let shared = Arc::new(Mutex::new(BrowserReturn::Waiting));
        let told = shared.clone();
        armed.insert(key.clone(), Armed { page: page.into(), cancel, until, listener: listener.clone(), state: shared });
        let started = std::thread::Builder::new().name("sign-in-return".into()).spawn(move || {
            let active = || !stopped.load(Ordering::Acquire) && Instant::now() < until;
            while active() {
                let accepted = listener.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(TcpListener::accept);
                let Some(accepted) = accepted else { break };
                match accepted {
                    Ok((mut socket, _)) => {
                        let accepted = request_target(&mut socket, until).and_then(|target| {
                            let address = format!("{}{}", callback.origin().ascii_serialization(), target);
                            (active() && target.split('?').next() == Some(callback.path()) && is_return(&address, &callback, &state)).then_some(address)
                        });
                        if let Some(address) = accepted {
                            // The callback is single-use. Release the listening socket before
                            // a possibly slow remote request. A refusal leaves manual paste.
                            listener.lock().unwrap_or_else(|e| e.into_inner()).take();
                            let done = active() && forward(&address);
                            if !done { *told.lock().unwrap_or_else(|e| e.into_inner()) = BrowserReturn::NotTaken; }
                            respond(&mut socket, if done { "200 OK" } else { "400 Bad Request" });
                            break;
                        }
                        respond(&mut socket, "400 Bad Request");
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(25)),
                    Err(_) => break,
                }
            }
            listener.lock().unwrap_or_else(|e| e.into_inner()).take();
        });
        if started.is_err() {
            armed.remove(&key);
            return BrowserReturn::CantListen;
        }
        BrowserReturn::Waiting
    }
}

/// A bounded GET request line. Never keep a socket open on behalf of a slow or malformed request.
fn request_target(socket: &mut TcpStream, until: Instant) -> Option<String> {
    let deadline = until.min(Instant::now() + Duration::from_secs(1));
    let mut bytes = Vec::new();
    socket.set_nonblocking(false).ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(100))).ok()?;
    while Instant::now() < deadline && bytes.len() < REQUEST_LIMIT {
        let mut chunk = [0; 512];
        let count = socket.read(&mut chunk).ok()?;
        if count == 0 { return None; }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() > REQUEST_LIMIT { return None; }
        if bytes.windows(4).any(|window| window == b"\r\n\r\n") {
            let end = bytes.windows(2).position(|pair| pair == b"\r\n")?;
            let line = std::str::from_utf8(&bytes[..end]).ok()?;
            let mut words = line.split(' ');
            if words.next()? != "GET" { return None; }
            let target = words.next()?;
            if !target.starts_with('/') || target.starts_with("//") || target.contains('#') || target.contains('\\') || !target.bytes().all(|b| (b'!'..=b'~').contains(&b)) { return None; }
            if !matches!(words.next()?, "HTTP/1.0" | "HTTP/1.1") || words.next().is_some() { return None; }
            return Some(target.into());
        }
    }
    None
}

fn respond(socket: &mut TcpStream, status: &str) {
    let _ = socket.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = write!(socket, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn available_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port()
    }

    fn page(port: u16) -> String {
        format!("https://example.test/authorize?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcallback&state=fixture")
    }

    fn browser(port: u16, target: &str) -> String {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        write!(socket, "GET {target} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
        let mut answer = String::new();
        socket.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn only_the_waiting_sign_ins_path_and_state_are_forwarded() {
        let forwarding = Forwarding::default();
        let port = available_port();
        let (send, received) = mpsc::channel();
        assert_eq!(forwarding.arm("test".into(), &page(port), LIFETIME, move |url| send.send(url.to_owned()).is_ok()), BrowserReturn::Waiting);
        assert_eq!(forwarding.arm("test".into(), &page(port), LIFETIME, |_| panic!("armed once")), BrowserReturn::Waiting, "a later poll hears it's still waiting");
        for target in ["/wrong?state=fixture&code=synthetic", "/other/../callback?state=fixture&code=synthetic", "/callback?state=wrong&code=synthetic", "/callback?state=fixture&state=fixture&code=synthetic"] {
            assert!(browser(port, target).starts_with("HTTP/1.1 400"));
            assert!(received.try_recv().is_err());
        }
        assert!(browser(port, "/callback?state=fixture&code=synthetic").starts_with("HTTP/1.1 200"));
        assert_eq!(received.recv_timeout(Duration::from_secs(1)).unwrap(), format!("http://127.0.0.1:{port}/callback?state=fixture&code=synthetic"));
    }

    #[test]
    fn a_busy_port_is_left_alone() {
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let forwarding = Forwarding::default();
        assert_eq!(forwarding.arm("test".into(), &page(port), LIFETIME, |_| panic!("a busy port must not forward")), BrowserReturn::PortBusy(port));
        drop(occupied);
        // A later poll cannot silently turn a busy-port paste flow into a new listener.
        assert_eq!(forwarding.arm("test".into(), &page(port), LIFETIME, |_| panic!("must not forward")), BrowserReturn::PortBusy(port), "still said, for the dialog");
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    }

    #[test]
    fn a_matched_return_releases_the_port_before_the_remote_box_answers() {
        let forwarding = Forwarding::default();
        let port = available_port();
        let (entered, wait) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        forwarding.arm("test".into(), &page(port), LIFETIME, move |_| {
            entered.send(()).unwrap();
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            true
        });
        let browser = std::thread::spawn(move || browser(port, "/callback?state=fixture&code=synthetic"));
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        let still_listening = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok();
        release.send(()).unwrap();
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
        assert!(!still_listening, "the browser or remote box must not keep the listener open");
    }

    #[test]
    fn a_return_the_other_computer_turns_down_is_said() {
        let forwarding = Forwarding::default();
        let port = available_port();
        forwarding.arm("test".into(), &page(port), LIFETIME, |_| false);
        assert!(browser(port, "/callback?state=fixture&code=synthetic").starts_with("HTTP/1.1 400"));
        assert_eq!(forwarding.arm("test".into(), &page(port), LIFETIME, |_| panic!("not again")), BrowserReturn::NotTaken);
    }

    #[test]
    fn a_page_that_returns_nowhere_on_this_computer_cant_be_waited_for() {
        let forwarding = Forwarding::default();
        let elsewhere = "https://example.test/authorize?redirect_uri=https%3A%2F%2Fexample.test%2Fcallback&state=fixture";
        assert_eq!(forwarding.arm("test".into(), elsewhere, LIFETIME, |_| panic!("nothing to forward")), BrowserReturn::CantListen);
    }

    #[test]
    fn a_cancelled_sign_in_releases_its_port_even_before_the_worker_wakes() {
        let forwarding = Forwarding::default();
        let port = available_port();
        forwarding.arm("test".into(), &page(port), LIFETIME, |_| panic!("cancelled"));
        forwarding.0.lock().unwrap().remove("test");
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    }

    #[test]
    fn an_expired_sign_in_releases_its_port() {
        let forwarding = Forwarding::default();
        let port = available_port();
        forwarding.arm("test".into(), &page(port), Duration::ZERO, |_| panic!("an expired sign-in must not forward"));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() { break; }
            assert!(Instant::now() < deadline, "the expired sign-in still holds its port");
            std::thread::yield_now();
        }
        assert_eq!(forwarding.arm("test".into(), &page(port), LIFETIME, |_| panic!("must not re-arm")), BrowserReturn::TimedOut);
        let changed = page(port).replace("state=fixture", "state=new");
        assert_eq!(forwarding.arm("test".into(), &changed, LIFETIME, |_| panic!("must not re-arm")), BrowserReturn::TimedOut);
        forwarding.arm("test".into(), &changed, LIFETIME, |_| panic!("must not re-arm"));
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    }
}
