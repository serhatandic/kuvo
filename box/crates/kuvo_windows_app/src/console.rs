//! Words for whoever ran a program of Kuvo's with no window of its own from a terminal. These are
//! windowed programs, which Windows gives no console: what's written goes where the output was sent
//! (a file, a pipe), or else to the terminal it was run from.

use std::io::Write as _;

use windows::{
    Win32::{
        Foundation::{CloseHandle, GENERIC_WRITE},
        Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, OPEN_EXISTING},
        System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE, WriteConsoleW},
    },
    core::w,
};

/// Whether the output goes to a file or a pipe. (One that's a terminal's may be another program's,
/// and isn't this one's to write to until it has joined it.)
fn sent_somewhere() -> bool {
    // SAFETY: plain questions.
    unsafe { GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|output| !output.is_invalid() && !output.0.is_null() && matches!(GetFileType(output), FILE_TYPE_DISK | FILE_TYPE_PIPE)) }
}

/// Joins the terminal this was run from, so what this runs can say its words there too.
pub fn join() {
    if !sent_somewhere() {
        // SAFETY: a plain call; with no terminal there, it does nothing.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

pub fn say(words: &str) {
    if sent_somewhere() {
        let _ = writeln!(std::io::stdout(), "{words}");
        return;
    }
    join();
    let words: Vec<u16> = format!("{words}\r\n").encode_utf16().collect();
    // SAFETY: the console's own name, opened to write these words to it and closed.
    unsafe {
        if let Ok(console) = CreateFileW(w!("CONOUT$"), GENERIC_WRITE.0, FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) {
            let _ = WriteConsoleW(console, &words, None, None);
            let _ = CloseHandle(console);
        }
    }
}
