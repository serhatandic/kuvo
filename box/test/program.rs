//! Install executable test fixtures. On Linux another thread can fork between
//! open and close, inheriting the writer until exec even with O_CLOEXEC.
//! Only the copier child opens the destination for writing, so after it exits
//! the fixture can run immediately without ETXTBSY.

use std::{
    fs,
    io::{self, Write},
    path::Path,
    process::Command,
};

pub fn copy(source: impl AsRef<Path>, program: impl AsRef<Path>) -> io::Result<()> {
    if !cfg!(target_os = "linux") {
        return fs::copy(source, program).map(drop);
    }
    let program = program.as_ref();
    let status = Command::new("/bin/cp")
        .arg(source.as_ref())
        .arg(program)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "copying {}: {status}",
            program.display()
        )));
    }
    Ok(())
}

#[allow(dead_code)] // Some test programs only copy an existing executable.
pub fn write(program: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    if !cfg!(target_os = "linux") {
        return fs::write(program, bytes);
    }
    let mut source = tempfile::NamedTempFile::new()?;
    source.write_all(bytes.as_ref())?;
    copy(source.path(), program)
}
