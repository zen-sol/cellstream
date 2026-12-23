//! Anonymous temporary files.
//!
//! The operating system deletes them even after a crash or a `kill -9`:
//! dropping the handle is the whole cleanup.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::{Error, Result};

/// An anonymous temporary file. In the unit tests its writes can fill a
/// simulated disk ([`tests::with_full_disk`]), the only portable way to
/// test a full disk (#304).
#[derive(Debug)]
pub(crate) struct TempFile(File);

impl TempFile {
    /// The file itself.
    pub(crate) fn into_file(self) -> File {
        self.0
    }

    /// Reads up to `buf.len()` bytes at `offset`, for who shares the file.
    pub(crate) fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut file = &self.0;
        file.seek(SeekFrom::Start(offset))?;
        file.read(buf)
    }
}

impl Read for TempFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for TempFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

impl Write for TempFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(test)]
        let buf = &buf[..tests::room(buf.len())?];
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// A new anonymous temporary file in `dir`.
///
/// # Errors
///
/// [`ErrorKind::Io`](crate::ErrorKind::Io) if `dir` is missing or not
/// writable: it is never created.
pub(crate) fn temp_file(dir: &Path) -> Result<TempFile> {
    tempfile::tempfile_in(dir).map(TempFile).map_err(|source| {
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
    Ok(file.into_file())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::ErrorKind;

    thread_local! {
        /// The bytes the temporary files of this thread can still write.
        static ROOM: Cell<u64> = const { Cell::new(u64::MAX) };
    }

    /// How many of `len` bytes a temporary file can write, taken from the
    /// room left; `StorageFull` when none is left.
    pub(super) fn room(len: usize) -> io::Result<usize> {
        let left = ROOM.get();
        if left == 0 && len > 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let n = usize::try_from(left).map_or(len, |left| len.min(left));
        ROOM.set(left - n as u64);
        Ok(n)
    }

    /// Runs `f` with a disk that has `room` bytes left for the temporary
    /// files of this thread, all together.
    pub(crate) fn with_full_disk<T>(room: u64, f: impl FnOnce() -> T) -> T {
        ROOM.set(room);
        let result = f();
        ROOM.set(u64::MAX);
        result
    }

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

    /// Asserts that `error` is the `Io` of the full disk of [`with_full_disk`].
    fn assert_full_disk(error: &Error, case: &str) {
        assert_eq!(error.kind(), ErrorKind::Io, "{case}: {error}");
        let source = std::error::Error::source(error).unwrap();
        let source = source.downcast_ref::<io::Error>().unwrap();
        assert_eq!(source.kind(), io::ErrorKind::StorageFull, "{case}");
    }

    /// Writes `name` in `dir`, with its temporary files there too: a Sheet
    /// of 2000 unique strings, 134 KB in the temporary files of xlsx and
    /// xls, a few KB deflated in that of ods.
    fn write_unique_strings(dir: &Path, name: &str) -> Result<()> {
        let options = crate::WriteOptions::default().temp_dir(dir);
        let mut writer = crate::create_path(dir.join(name), options)?;
        writer.start_sheet("S", &[])?;
        for row in 0..2000 {
            let text = format!("{row:06} {}", "x".repeat(60));
            writer.add_row(row, [(0, crate::CellInput::new(text.as_str()))], None)?;
        }
        writer.finish().map(drop)
    }

    // Spec §10.3, §12: a disk that fills up while a Writer writes its
    // temporary files is a clean `Io`, with no file left in the directory:
    // no temporary file and no final file, not even a partial one.
    #[test]
    fn a_full_disk_fails_the_writers_and_leaves_no_file() {
        for name in ["out.xlsx", "out.xls", "out.ods"] {
            for room in [0, 1, 2_000] {
                let dir = tempfile::tempdir().unwrap();
                let written = with_full_disk(room, || write_unique_strings(dir.path(), name));
                assert_full_disk(&written.unwrap_err(), &format!("{name}, {room}"));
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
            }
        }
    }

    // Spec §10.3, §12: a disk that fills up while `spool` copies the input
    // is a clean `Io`, with no temporary file left.
    #[test]
    fn a_full_disk_fails_spool() {
        let dir = tempfile::tempdir().unwrap();
        let copied = with_full_disk(10, || spool(&[0; 100][..], dir.path()));
        assert_full_disk(&copied.unwrap_err(), "spool");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// The first error of reading every row of the first Sheet of `file`
    /// with the smallest Memory Budget, and the error of a later call.
    fn read_rows(file: Vec<u8>) -> (Error, Error) {
        let options = crate::ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = crate::Reader::open(io::Cursor::new(file), options).unwrap();
        reader.select_sheet(0).unwrap();
        let error = loop {
            match reader.next_row() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("every row read"),
                Err(error) => break error,
            }
        };
        (error, reader.sheets().unwrap_err())
    }

    // Spec §8.2, §10.2, §12: past half of the smallest budget the Shared
    // Strings Table of the Reader spills to disk: 20,000 unique strings,
    // 1.3 MB, go to disk for 0.8 MB. A disk that fills up then is an `Io`
    // that poisons the Reader.
    #[test]
    fn a_full_disk_poisons_the_reader_when_strings_spill() {
        for format in [crate::Format::Xlsx, crate::Format::Xls] {
            let options = crate::WriteOptions::default();
            let mut writer = crate::Writer::create(Vec::new(), format, options).unwrap();
            writer.start_sheet("S", &[]).unwrap();
            for row in 0..20_000 {
                let text = format!("{row:06} {}", "x".repeat(60));
                let cells = [(0, crate::CellInput::new(text.as_str()))];
                writer.add_row(row, cells, None).unwrap();
            }
            let file = writer.finish().unwrap();
            for room in [0, 1, 50_000] {
                let (error, later) = with_full_disk(room, || read_rows(file.clone()));
                assert_full_disk(&error, &format!("{format:?}, {room}"));
                assert_eq!(later.kind(), ErrorKind::Usage, "{format:?}, {room}");
            }
        }
    }
}
