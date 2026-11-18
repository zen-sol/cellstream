//! Anonymous temporary files.
//!
//! The operating system deletes them even after a crash or a `kill -9`:
//! dropping the handle is the whole cleanup.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::{Error, Result};

/// A new anonymous temporary file in `dir`.
///
/// # Errors
///
/// [`ErrorKind::Io`](crate::ErrorKind::Io) if `dir` is missing or not
/// writable: it is never created.
pub(crate) fn temp_file(dir: &Path) -> Result<File> {
    tempfile::tempfile_in(dir).map_err(|source| {
        Error::io(
            format!("cannot create a temporary file in '{}'", dir.display()),
            source,
        )
    })
}

/// Copies an input that cannot seek into an anonymous temporary file in
/// `temp_dir`, and returns the file positioned at its start.
///
/// Opening a Workbook other than csv needs [`Seek`]: use `spool` for a pipe or
/// a socket. cellstream never does it behind your back. The copy takes as
/// much disk space as the input.
///
/// # Errors
///
/// [`ErrorKind::Io`](crate::ErrorKind::Io) if `temp_dir` is missing or not
/// writable (it is never created), or if reading the input or writing the
/// copy fails.
///
/// # Examples
///
/// ```
/// use std::io::Read;
///
/// let mut copy = cellstream::spool(&b"a,b\r\n1,2\r\n"[..], &std::env::temp_dir())?;
/// let mut text = String::new();
/// copy.read_to_string(&mut text)?;
/// assert_eq!(text, "a,b\r\n1,2\r\n");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn spool(mut source: impl Read, temp_dir: &Path) -> Result<File> {
    let mut file = temp_file(temp_dir)?;
    io::copy(&mut source, &mut file)
        .and_then(|_| file.seek(SeekFrom::Start(0)))
        .map_err(|source| Error::io("cannot copy the input to a temporary file", source))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn missing_dir_is_io_and_not_created() {
        let parent = tempfile::tempdir().unwrap();
        let missing = parent.path().join("missing");
        let error = temp_file(&missing).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(!missing.exists());
    }

    #[test]
    fn temp_file_leaves_no_entry_in_the_dir() {
        let dir = tempfile::tempdir().unwrap();
        let file = temp_file(dir.path()).unwrap();
        drop(file);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
