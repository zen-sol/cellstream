//! `spool`: copying an input without seek into an anonymous temporary file.

use std::io::{self, Read, Seek, SeekFrom};

use cellstream::ErrorKind;

/// A reader that fails after `ok` bytes.
struct FailingRead {
    ok: usize,
}

impl Read for FailingRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ok == 0 {
            return Err(io::Error::other("injected failure"));
        }
        let n = buf.len().min(self.ok);
        buf[..n].fill(b'x');
        self.ok -= n;
        Ok(n)
    }
}

#[test]
fn copy_starts_at_the_beginning_and_can_seek() {
    let dir = tempfile::tempdir().unwrap();
    let input = vec![7u8; 100_000];
    let mut copy = cellstream::spool(&input[..], dir.path()).unwrap();
    assert_eq!(copy.seek(SeekFrom::End(0)).unwrap(), 100_000);
    copy.seek(SeekFrom::Start(0)).unwrap();
    let mut read = Vec::new();
    copy.read_to_end(&mut read).unwrap();
    assert_eq!(read, input);
}

#[test]
fn copy_leaves_no_entry_in_the_temp_dir() {
    let dir = tempfile::tempdir().unwrap();
    let copy = cellstream::spool(&b"data"[..], dir.path()).unwrap();
    // On Unix the file never has a name; on Windows it is deleted on close.
    #[cfg(unix)]
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    drop(copy);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn missing_temp_dir_is_io_and_never_created() {
    let parent = tempfile::tempdir().unwrap();
    let missing = parent.path().join("missing");
    let error = cellstream::spool(&b"data"[..], &missing).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    assert!(!missing.exists());
}

// Spec §12: a temporary directory that cannot be written, here a file in
// its place, is a clean `Io` error.
#[test]
fn a_temp_dir_that_cannot_be_written_is_io() {
    let parent = tempfile::tempdir().unwrap();
    let not_a_dir = parent.path().join("file");
    std::fs::write(&not_a_dir, b"").unwrap();
    let error = cellstream::spool(&b"data"[..], &not_a_dir).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 1);
}

#[test]
fn failing_input_is_io_with_the_cause() {
    let dir = tempfile::tempdir().unwrap();
    let error = cellstream::spool(FailingRead { ok: 10 }, dir.path()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    let cause = std::error::Error::source(&error).unwrap().to_string();
    assert_eq!(cause, "injected failure");
}
