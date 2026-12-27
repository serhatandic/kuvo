//! `eprintln!` and `println!` for every program of Kuvo's that carry on where the line can't be
//! written. The standard ones panic there, and Kuvo's logs are files on the same disk as all it
//! keeps: on a full one, saying that something couldn't be saved ended the task that said it.
//!
//! A crate's root takes them in, for all its modules, in place of the standard ones:
//!
//! ```
//! #[macro_use]
//! extern crate kuvo_log;
//! # fn main() { eprintln!("Kuvo couldn't save it: {}", "no space left"); }
//! ```
//!
//! `tests/taken_in.rs` fails where a crate that prints doesn't.

use std::{
    fmt,
    io::{self, Write},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

static LOST: AtomicU64 = AtomicU64::new(0);
static ANSWER_LOST: AtomicBool = AtomicBool::new(false);

/// A line in the log. (In a crate's own tests the standard one, which the test harness catches.)
#[macro_export]
macro_rules! eprintln {
    () => { $crate::eprintln!("") };
    ($($said:tt)*) => {{
        #[cfg(test)]
        ::std::eprintln!($($said)*);
        #[cfg(not(test))]
        $crate::log(::std::format_args!($($said)*));
    }};
}

/// A line of a command's answer.
#[macro_export]
macro_rules! println {
    () => { $crate::println!("") };
    ($($said:tt)*) => {{
        #[cfg(test)]
        ::std::println!($($said)*);
        #[cfg(not(test))]
        $crate::answer(::std::format_args!($($said)*));
    }};
}

#[doc(hidden)]
pub fn log(said: fmt::Arguments) {
    log_to(&mut io::stderr(), &LOST, said);
}

#[doc(hidden)]
pub fn answer(said: fmt::Arguments) {
    if writeln!(io::stdout().lock(), "{said}").is_err() {
        ANSWER_LOST.store(true, Relaxed);
    }
}

/// Whether part of what this command answered couldn't be written, as into a file on a full disk or
/// to a program that's gone. The command then doesn't say it went well.
pub fn answer_lost() -> bool {
    ANSWER_LOST.load(Relaxed)
}

/// Each line goes in one piece, so those of two processes don't mix. Once there's room again, the
/// log says how many are missing.
fn log_to(log: &mut impl Write, lost: &AtomicU64, said: fmt::Arguments) {
    let missing = lost.swap(0, Relaxed);
    let line = match missing {
        0 => format!("{said}\n"),
        // (The last one may have been cut off in the middle.)
        _ => format!("\n(Lines missing here, as the log couldn't be written: {missing})\n{said}\n"),
    };
    if log.write_all(line.as_bytes()).is_err() {
        lost.fetch_add(missing + 1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A log with room for so many bytes.
    struct Disk(Vec<u8>, usize);

    impl Write for Disk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let fits = bytes.len().min(self.1 - self.0.len());
            if fits == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.0.extend(&bytes[..fits]);
            Ok(fits)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_full_disk_ends_nothing_and_the_log_says_what_is_missing_once_there_is_room() {
        let (mut disk, lost) = (Disk(Vec::new(), 8), AtomicU64::new(0));
        for said in ["one", "two and more", "three", "four"] {
            log_to(&mut disk, &lost, format_args!("{said}"));
        }
        disk.1 = 1000;
        for said in ["five", "six"] {
            log_to(&mut disk, &lost, format_args!("{said}"));
        }
        assert_eq!(
            String::from_utf8(disk.0).unwrap(),
            "one\ntwo \n(Lines missing here, as the log couldn't be written: 3)\nfive\nsix\n"
        );
    }
}
