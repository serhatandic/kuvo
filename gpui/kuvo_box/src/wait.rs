//! Waiting on one socket and a wake together, so a connection's own thread sleeps until there's
//! something to read, room to write (when it has something unsent), or something handed to it
//! to send, and nothing polls on a timer. The one place each system's way of waiting lives: on
//! Unix `poll` with a pipe that wakes it; on Windows the system's socket notifications
//! (`polling`), woken by its own notify.

use std::io;
use std::net::TcpStream;
use std::time::Duration;

/// A socket as the system knows it (its descriptor, or its handle on Windows).
#[cfg(unix)]
pub(crate) type Raw = std::os::fd::RawFd;
#[cfg(windows)]
pub(crate) type Raw = std::os::windows::io::RawSocket;

/// `stream`'s socket as the system knows it.
pub(crate) fn raw_of(stream: &TcpStream) -> Raw {
    #[cfg(unix)]
    return std::os::fd::AsRawFd::as_raw_fd(stream);
    #[cfg(windows)]
    return std::os::windows::io::AsRawSocket::as_raw_socket(stream);
}

/// Asks the system to keep at most `bytes` of what's sent waiting on the socket.
pub(crate) fn set_send_buffer(raw: Raw, bytes: usize) {
    let size = bytes as i32;
    #[cfg(unix)]
    // SAFETY: an int option, its size given, on a descriptor the caller owns.
    unsafe {
        libc::setsockopt(raw, libc::SOL_SOCKET, libc::SO_SNDBUF, (&size as *const i32).cast(), std::mem::size_of::<i32>() as libc::socklen_t)
    };
    #[cfg(windows)]
    // SAFETY: an int option, its size given, on a socket the caller owns.
    unsafe {
        use windows_sys::Win32::Networking::WinSock::{SO_SNDBUF, SOL_SOCKET, setsockopt};
        setsockopt(raw as usize, SOL_SOCKET, SO_SNDBUF, (&size as *const i32).cast(), std::mem::size_of::<i32>() as i32)
    };
}

pub(crate) use system::{Wake, Waiter};

#[cfg(unix)]
mod system {
    use super::*;
    use std::os::fd::RawFd;
    use std::sync::Arc;

    /// A pipe that wakes the socket's thread: written by whoever hands it something to send.
    pub(crate) struct Wake {
        read: RawFd,
        write: RawFd,
    }

    impl Wake {
        fn new() -> io::Result<Wake> {
            let mut ends = [0 as RawFd; 2];
            // SAFETY: `ends` is two descriptors' room, which pipe fills.
            if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            for end in ends {
                // SAFETY: `end` is a descriptor pipe just made.
                unsafe {
                    libc::fcntl(end, libc::F_SETFL, libc::fcntl(end, libc::F_GETFL) | libc::O_NONBLOCK);
                    libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC);
                }
            }
            Ok(Wake { read: ends[0], write: ends[1] })
        }

        pub(crate) fn wake(&self) {
            // SAFETY: one byte from a buffer of one, to a descriptor this owns. Full means woken already.
            unsafe { libc::write(self.write, [1u8].as_ptr().cast(), 1) };
        }

        fn drain(&self) {
            let mut buffer = [0u8; 64];
            // SAFETY: reads at most the buffer's length from a descriptor this owns.
            while unsafe { libc::read(self.read, buffer.as_mut_ptr().cast(), buffer.len()) } > 0 {}
        }
    }

    impl Drop for Wake {
        fn drop(&mut self) {
            // SAFETY: both are this pipe's own, closed once.
            unsafe {
                libc::close(self.read);
                libc::close(self.write);
            }
        }
    }

    /// One socket's waiting, and what wakes it.
    pub(crate) struct Waiter {
        raw: RawFd,
        wake: Arc<Wake>,
    }

    impl Waiter {
        /// Waits on `raw`, which stays open for as long as this is kept.
        pub(crate) fn new(raw: RawFd) -> io::Result<Waiter> {
            Ok(Waiter { raw, wake: Arc::new(Wake::new()?) })
        }

        /// What wakes it, for whoever hands its thread something.
        pub(crate) fn wake(&self) -> Arc<Wake> {
            self.wake.clone()
        }

        /// Takes back the wakes so far, before looking at what was handed over.
        pub(crate) fn drain(&self) {
            self.wake.drain();
        }

        /// Sleeps until the socket can be read (or written, with `write`), it's woken, or
        /// `within` passes (none: however long it takes). An error where it can't wait at all,
        /// so its thread ends rather than spinning.
        pub(crate) fn wait(&self, write: bool, within: Option<Duration>) -> io::Result<()> {
            let mut waits = [
                libc::pollfd { fd: self.raw, events: libc::POLLIN | if write { libc::POLLOUT } else { 0 }, revents: 0 },
                libc::pollfd { fd: self.wake.read, events: libc::POLLIN, revents: 0 },
            ];
            let timeout = within.map_or(-1, |within| within.as_millis().min(i32::MAX as u128) as libc::c_int);
            // SAFETY: two entries, both descriptors open for as long as this is kept.
            if unsafe { libc::poll(waits.as_mut_ptr(), 2, timeout) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::os::windows::io::{BorrowedSocket, RawSocket};
    use std::sync::Arc;

    use polling::{Event, Events, Poller};

    /// What wakes the socket's thread: the system's notify on its poller.
    pub(crate) struct Wake(Arc<Poller>);

    impl Wake {
        pub(crate) fn wake(&self) {
            // (A notify that can't be sent leaves the thread to its socket's own news.)
            let _ = self.0.notify();
        }
    }

    /// One socket's waiting, and what wakes it.
    pub(crate) struct Waiter {
        raw: RawSocket,
        poller: Arc<Poller>,
        wake: Arc<Wake>,
    }

    impl Waiter {
        /// Waits on `raw`, which stays open for as long as this is kept (it's let go as this goes).
        pub(crate) fn new(raw: RawSocket) -> io::Result<Waiter> {
            let poller = Arc::new(Poller::new()?);
            // SAFETY: the socket stays open until this Waiter drops, which deletes it first.
            unsafe { poller.add(raw, Event::readable(0))? };
            Ok(Waiter { raw, wake: Arc::new(Wake(poller.clone())), poller })
        }

        pub(crate) fn wake(&self) -> Arc<Wake> {
            self.wake.clone()
        }

        /// (A notify is taken back by the wait it ends.)
        pub(crate) fn drain(&self) {}

        pub(crate) fn wait(&self, write: bool, within: Option<Duration>) -> io::Result<()> {
            // SAFETY: the socket is open for as long as this is kept.
            let socket = unsafe { BorrowedSocket::borrow_raw(self.raw) };
            // (Interest lasts for one event: asked for again before each wait.)
            let interest = if write { Event::all(0) } else { Event::readable(0) };
            self.poller.modify(socket, interest)?;
            let mut events = Events::new();
            match self.poller.wait(&mut events, within) {
                Err(error) if error.kind() != io::ErrorKind::Interrupted => Err(error),
                _ => Ok(()),
            }
        }
    }

    impl Drop for Waiter {
        fn drop(&mut self) {
            // SAFETY: still open: the socket is closed only after this Waiter.
            let _ = self.poller.delete(unsafe { BorrowedSocket::borrow_raw(self.raw) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::time::Instant;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (far, _) = listener.accept().unwrap();
        near.set_nonblocking(true).unwrap();
        (near, far)
    }

    /// A socket's thread waits on a read, and wakes for what comes in or what's handed to it, on
    /// every system the app runs on (#5081: Windows had no terminal).
    #[test]
    fn a_wait_ends_for_what_comes_in_and_for_a_wake_and_not_before() {
        let (near, mut far) = pair();
        let waiter = Waiter::new(raw_of(&near)).unwrap();
        // Nothing yet: it waits its time out.
        let started = Instant::now();
        waiter.wait(false, Some(Duration::from_millis(200))).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(150), "it waited for nothing");
        // Woken (as another thread wakes it, handing over something to send): it ends at once.
        waiter.wake().wake();
        let started = Instant::now();
        waiter.wait(false, Some(Duration::from_secs(20))).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10), "a wake ended it");
        waiter.drain();
        // Something to read: it ends at once.
        far.write_all(b"ls\r").unwrap();
        let started = Instant::now();
        waiter.wait(false, Some(Duration::from_secs(20))).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10), "what came in ended it");
        drop(waiter);
    }
}
