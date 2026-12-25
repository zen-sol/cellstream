//! Anonymous temporary files.
//!
//! The operating system deletes them even after a crash or a `kill -9`:
//! dropping the handle is the whole cleanup.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use aes::Aes256;
use ctr::cipher::{InnerIvInit, KeyInit, StreamCipher, StreamCipherSeek};
use ctr::{Ctr128BE, CtrCore};

use crate::{Error, Result};

/// An anonymous temporary file. In the unit tests its writes can fill a
/// simulated disk ([`tests::with_full_disk`]), the only portable way to
/// test a full disk (#304).
#[derive(Debug)]
pub(crate) struct TempFile {
    file: File,
    /// Encrypts what goes to disk, for a Workbook with a password. Every
    /// byte is written once: the files only grow.
    cipher: Option<Box<Cipher>>,
}

impl TempFile {
    /// Reads up to `buf.len()` bytes at `offset`, for who shares the file.
    pub(crate) fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut file = &self.file;
        file.seek(SeekFrom::Start(offset))?;
        let read = file.read(buf)?;
        if let Some(cipher) = &self.cipher {
            cipher.apply(offset, &mut buf[..read])?;
        }
        Ok(read)
    }
}

impl Read for TempFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cipher.is_none() {
            return self.file.read(buf);
        }
        let position = self.file.stream_position()?;
        self.read_at(buf, position)
    }
}

impl Seek for TempFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

impl Write for TempFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(test)]
        let buf = &buf[..tests::room(buf.len())?];
        let Some(cipher) = &self.cipher else {
            return self.file.write(buf);
        };
        // At a time, what a `BufWriter` writes.
        let mut chunk = [0; 8 * 1024];
        let len = buf.len().min(chunk.len());
        let chunk = &mut chunk[..len];
        chunk.copy_from_slice(&buf[..len]);
        cipher.apply(self.file.stream_position()?, chunk)?;
        self.file.write(chunk)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// The cipher of one temporary file (spec §10.3): AES-256 in counter mode,
/// which reads and writes at any position. Its random key is only here and
/// for this file only, so the counter starts from 0.
struct Cipher(Aes256);

impl Cipher {
    fn new() -> io::Result<Self> {
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(io::Error::other)?;
        Ok(Self(Aes256::new(&key.into())))
    }

    /// Encrypts or decrypts `bytes`, which are at `offset` of the file.
    fn apply(&self, offset: u64, bytes: &mut [u8]) -> io::Result<()> {
        let core = CtrCore::inner_iv_init(self.0.clone(), &[0; 16].into());
        let mut cipher = Ctr128BE::from_core(core);
        cipher
            .try_seek(offset)
            .and_then(|()| cipher.try_apply_keystream(bytes))
            .map_err(io::Error::other)
    }
}

impl fmt::Debug for Cipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cipher(..)")
    }
}

/// Where a Reader or a Writer creates its temporary files, and whether they
/// are encrypted: they are when the Workbook has a password (spec §9.5).
#[derive(Debug, Clone)]
pub(crate) struct TempDir {
    path: PathBuf,
    encrypted: bool,
}

impl TempDir {
    pub(crate) fn new(path: PathBuf, encrypted: bool) -> Self {
        Self { path, encrypted }
    }

    /// A new anonymous temporary file, with a key of its own if encrypted.
    ///
    /// # Errors
    ///
    /// Those of [`temp_file`], and [`ErrorKind::Io`](crate::ErrorKind::Io)
    /// if the system gives no random key.
    pub(crate) fn file(&self) -> Result<TempFile> {
        let mut file = temp_file(&self.path)?;
        if self.encrypted {
            let cipher = Cipher::new()
                .map_err(|source| Error::io("cannot encrypt a temporary file", source))?;
            file.cipher = Some(Box::new(cipher));
        }
        Ok(file)
    }
}

/// A new anonymous temporary file in `dir`, not encrypted.
///
/// # Errors
///
/// [`ErrorKind::Io`](crate::ErrorKind::Io) if `dir` is missing or not
/// writable: it is never created.
pub(crate) fn temp_file(dir: &Path) -> Result<TempFile> {
    let file = tempfile::tempfile_in(dir).map_err(|source| {
        Error::io(
            format!("cannot create a temporary file in '{}'", dir.display()),
            source,
        )
    })?;
    Ok(TempFile { file, cipher: None })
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
    Ok(file.file)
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

    /// What the disk holds of `file`.
    fn on_disk(file: &TempFile) -> Vec<u8> {
        let mut bytes = Vec::new();
        (&file.file).seek(SeekFrom::Start(0)).unwrap();
        (&file.file).read_to_end(&mut bytes).unwrap();
        bytes
    }

    // Spec §10.3 (#32, user decision): the temporary files of a Workbook
    // with a password are encrypted, each with a key of its own; without a
    // password nothing changes.
    #[test]
    fn an_encrypted_temp_file_holds_no_clear_text() {
        // Two equal blocks of 16 bytes must not look equal either.
        let secret = b"secret of 16 by.".repeat(2_000);
        let write = |dir: TempDir| {
            let mut file = dir.file().unwrap();
            file.write_all(&secret).unwrap();
            on_disk(&file)
        };
        let dir = std::env::temp_dir();
        assert_eq!(write(TempDir::new(dir.clone(), false)), secret);
        let first = write(TempDir::new(dir.clone(), true));
        assert_eq!(first.len(), secret.len());
        let blocks: std::collections::HashSet<_> = first.chunks(16).collect();
        assert_eq!(blocks.len(), 2_000);
        assert!(!blocks.contains(&secret[..16]));
        assert_ne!(first, write(TempDir::new(dir, true)));
    }

    // Spec §10.3 (#32, user decision): with random access, and appended to
    // after a read, as the string store and the sort of the Cells do.
    #[test]
    fn an_encrypted_temp_file_reads_back_at_any_position() {
        let bytes: Vec<u8> = (0..50_000_u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut file = TempDir::new(std::env::temp_dir(), true).file().unwrap();
        for piece in [&bytes[..5], &bytes[5..20_000]] {
            file.write_all(piece).unwrap();
        }
        for (at, len) in [(19_990, 10), (0, 1), (4, 3), (8_191, 2), (17, 12_000)] {
            let mut read = vec![0; len];
            file.seek(SeekFrom::Start(at as u64)).unwrap();
            file.read_exact(&mut read).unwrap();
            assert_eq!(read, bytes[at..at + len], "{len} at {at}");
        }
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(&bytes[20_000..]).unwrap();
        let mut read = [0; 100];
        assert_eq!(file.read_at(&mut read, 19_950).unwrap(), 100);
        assert_eq!(read, bytes[19_950..20_050]);
        let mut all = Vec::new();
        file.seek(SeekFrom::Start(0)).unwrap();
        file.read_to_end(&mut all).unwrap();
        assert!(all == bytes);
    }

    // A write that the disk takes only in part must not shift the cipher.
    #[test]
    fn an_encrypted_temp_file_survives_a_short_write() {
        let mut file = TempDir::new(std::env::temp_dir(), true).file().unwrap();
        let written = with_full_disk(7, || file.write(b"0123456789")).unwrap();
        assert_eq!(written, 7);
        file.write_all(b"789").unwrap();
        let mut read = [0; 10];
        assert_eq!(file.read_at(&mut read, 0).unwrap(), 10);
        assert_eq!(&read, b"0123456789");
    }

    // #32, user decision: the key is only in memory, never in a log.
    #[test]
    fn debug_never_shows_the_key_of_a_temp_file() {
        let file = TempDir::new(std::env::temp_dir(), true).file().unwrap();
        assert!(format!("{file:?}").ends_with("cipher: Some(Cipher(..)) }"));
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
