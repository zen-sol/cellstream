//! The private ZIP reader of xlsx (and later ods): with
//! [`zip_archive`](crate::zip_archive) for writing, the only module that
//! knows the `zip` crate (spec §4.6).
//!
//! Only the central directory comes from the `zip` crate, and it stays in
//! RAM (spec §9.1): each entry is our own reader over the shared source, so
//! a Sheet and the Shared Strings Table can be read at the same time.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};

use flate2::Crc;
use flate2::read::DeflateDecoder;
use zip::CompressionMethod;

use crate::zip_archive::part;
use crate::{Error, ErrorKind, Result};

/// A ZIP archive open for reading: the central directory in RAM, the entries
/// read on demand (spec §9.1).
pub(crate) struct ZipSource<R> {
    archive: zip::ZipArchive<SharedSource<R>>,
    source: SharedSource<R>,
}

impl<R: Read + Seek> ZipSource<R> {
    /// Reads the central directory of the archive in `source`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a ZIP that cannot be read,
    /// [`ErrorKind::Io`] if reading fails.
    pub(crate) fn new(source: R) -> Result<Self> {
        let source = SharedSource {
            inner: Arc::new(Mutex::new(source)),
            position: 0,
        };
        let archive = zip::ZipArchive::new(source.clone()).map_err(read_zip_error)?;
        Ok(Self { archive, source })
    }

    /// Whether the archive has an entry for the part `name`, matched as in
    /// [`same_part`].
    pub(crate) fn has(&self, name: &str) -> bool {
        self.archive
            .file_names()
            .any(|found| found.is_ok_and(|found| same_part(&found, name)))
    }

    /// The entry of the part `name`, or none if the archive has no such
    /// entry. Names match as in [`same_part`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if two entries match or the entry cannot be
    /// read, [`ErrorKind::Io`] if reading fails.
    pub(crate) fn entry(&mut self, name: &str) -> Result<Option<ZipEntry<R>>> {
        let mut matching = (0..self.archive.len()).filter(|&index| {
            self.archive
                .name_for_index(index)
                .is_some_and(|found| found.is_ok_and(|found| same_part(&found, name)))
        });
        let Some(index) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() {
            return Err(corrupt(name, "two entries have the name of the part"));
        }
        let entry = self
            .archive
            .by_index_raw(index)
            .map_err(|error| read_zip_error(error).with_location(part(name)))?;
        // APPNOTE 4.4.4: bit 0 of the general purpose flags.
        if entry.encrypted() {
            return Err(
                Error::new(ErrorKind::Encrypted, "the ZIP entry is encrypted")
                    .with_location(part(name)),
            );
        }
        let mut window = self.source.clone();
        window.position = entry
            .data_start()
            .ok_or_else(|| corrupt(name, "its data cannot be found"))?;
        let window = window.take(entry.compressed_size());
        // APPNOTE 4.4.5: 0 is stored, 8 is deflated.
        let body = match entry.compression() {
            CompressionMethod::Stored => Body::Stored(window),
            CompressionMethod::Deflated => Body::Deflated(DeflateDecoder::new(window)),
            other => {
                return Err(corrupt(
                    name,
                    &format!("the compression method {other} is neither stored nor deflate"),
                ));
            }
        };
        Ok(Some(ZipEntry {
            body,
            name: name.to_owned(),
            crc: Crc::new(),
            len: 0,
            expected_crc: entry.crc32(),
            expected_len: entry.size(),
        }))
    }
}

/// Whether the ZIP item name `a` and the part name `b` name the same part:
/// a leading `/`, the difference between `\` and `/` and percent-encoding
/// (ECMA-376 Part 2 §7.3.4–7.3.5) do not count (spec §9.1), nor does the
/// case of ASCII letters (§6.2.2.3).
fn same_part(a: &str, b: &str) -> bool {
    fn normal(name: &str) -> Vec<u8> {
        let name = name.strip_prefix(['/', '\\']).unwrap_or(name);
        let bytes = name.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while let Some(&byte) = bytes.get(at) {
            let escaped = (byte == b'%')
                .then(|| bytes.get(at + 1..at + 3))
                .flatten()
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(crate::hex::parse)
                .and_then(|byte| u8::try_from(byte).ok());
            let (byte, len) = escaped.map_or((byte, 1), |decoded| (decoded, 3));
            out.push(match byte {
                b'\\' => b'/',
                other => other.to_ascii_lowercase(),
            });
            at += len;
        }
        out
    }
    normal(a) == normal(b)
}

/// The most bytes an end of central directory record takes: 22, and a
/// comment of at most 65,535 (APPNOTE 4.3.16).
const MAX_END_LEN: u64 = 22 + 0xFFFF;

/// An end of central directory record (APPNOTE 4.3.16), with the values of
/// its Zip64 record (4.3.14) when it has one.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by ZipSource from #588 Z2")
)]
#[derive(Debug, PartialEq, Eq)]
struct End {
    /// The entries the central directory says it has.
    entries: u64,
    /// Where the central directory starts, as the record says.
    start: u64,
    /// The bytes of the central directory.
    size: u64,
    /// Where the central directory ends: where the Zip64 record or this
    /// record starts.
    limit: u64,
}

/// The positions of the end of central directory records in the last
/// 65,557 bytes of `source`, in the order they are tried (spec §9.1): first
/// the records whose comment ends at the end of the file, then the others,
/// each group from the end backward.
///
/// # Errors
///
/// [`ErrorKind::Io`] if reading fails.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by ZipSource from #588 Z2")
)]
fn end_candidates<R: Read + Seek>(source: &mut R) -> Result<Vec<u64>> {
    let len = source.seek(SeekFrom::End(0)).map_err(read_error)?;
    let from = len.saturating_sub(MAX_END_LEN);
    source.seek(SeekFrom::Start(from)).map_err(read_error)?;
    // Fixed size: at most 64 KiB, outside the budget (spec §10.1).
    let mut tail = Vec::new();
    source
        .take(MAX_END_LEN)
        .read_to_end(&mut tail)
        .map_err(read_error)?;
    let mut candidates: Vec<(u64, bool)> = tail
        .windows(22)
        .enumerate()
        .filter(|(_, record)| record.starts_with(b"PK\x05\x06"))
        .map(|(offset, record)| {
            let at = from + offset as u64;
            let comment = u64::from(u16::from_le_bytes([record[20], record[21]]));
            (at, at + 22 + comment == len)
        })
        .rev()
        .collect();
    // Stable: each group keeps its order from the end backward.
    candidates.sort_by_key(|&(_, whole)| !whole);
    Ok(candidates.into_iter().map(|(at, _)| at).collect())
}

/// The end of central directory record at `at` (APPNOTE 4.3.16), and its
/// Zip64 record (4.3.14) if a locator (4.3.15) comes right before it.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a record that cannot be read or an archive on
/// several disks, [`ErrorKind::Io`] if reading fails.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by ZipSource from #588 Z2")
)]
fn read_end<R: Read + Seek>(source: &mut R, at: u64) -> Result<End> {
    let record: [u8; 22] = read_array(source, at)?;
    if u16_at(&record, 4) != 0 || u16_at(&record, 6) != 0 {
        return Err(broken_end("the archive spans several disks"));
    }
    let end = End {
        entries: u16_at(&record, 10).into(),
        size: u32_at(&record, 12).into(),
        start: u32_at(&record, 16).into(),
        limit: at,
    };
    let Some(locator_at) = at.checked_sub(20) else {
        return Ok(end);
    };
    let locator: [u8; 20] = read_array(source, locator_at)?;
    if !locator.starts_with(b"PK\x06\x07") {
        return Ok(end);
    }
    if u32_at(&locator, 4) != 0 || u32_at(&locator, 16) != 1 {
        return Err(broken_end("the archive spans several disks"));
    }
    // Spec §9.1: with data before the archive the locator points too early;
    // then the record of version 1, 56 bytes, right before the locator.
    let mut found = None;
    for record_at in [Some(u64_at(&locator, 8)), locator_at.checked_sub(56)]
        .into_iter()
        .flatten()
    {
        let record: [u8; 56] = match read_array(source, record_at) {
            Ok(record) => record,
            Err(error) if error.kind() == ErrorKind::Corrupt => continue,
            Err(error) => return Err(error),
        };
        if record.starts_with(b"PK\x06\x06") {
            found = Some((record_at, record));
            break;
        }
    }
    let Some((record_at, record)) = found else {
        return Err(broken_end("the Zip64 end of central directory is missing"));
    };
    if u32_at(&record, 16) != 0 || u32_at(&record, 20) != 0 {
        return Err(broken_end("the archive spans several disks"));
    }
    Ok(End {
        entries: u64_at(&record, 32),
        size: u64_at(&record, 40),
        start: u64_at(&record, 48),
        limit: record_at,
    })
}

/// The `N` bytes at `at` of `source`.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] if the source ends before, [`ErrorKind::Io`] if
/// reading fails.
fn read_array<const N: usize, R: Read + Seek>(source: &mut R, at: u64) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    source
        .seek(SeekFrom::Start(at))
        .and_then(|_| source.read_exact(&mut bytes))
        .map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                broken_end("it ends past the end of the file")
            } else {
                read_error(error)
            }
        })?;
    Ok(bytes)
}

/// The little-endian `u16` at `at` of `N` bytes; `at + 1` is within `N` at
/// every call, with constant offsets.
fn u16_at<const N: usize>(bytes: &[u8; N], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// The little-endian `u32` at `at` of `N` bytes, as [`u16_at`].
fn u32_at<const N: usize>(bytes: &[u8; N], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The little-endian `u64` at `at` of `N` bytes, as [`u16_at`].
fn u64_at<const N: usize>(bytes: &[u8; N], at: usize) -> u64 {
    u64::from(u32_at(bytes, at)) | (u64::from(u32_at(bytes, at + 4)) << 32)
}

/// An error of the source while reading the central directory.
fn read_error(error: io::Error) -> Error {
    Error::io("cannot read the ZIP archive", error)
}

/// An [`ErrorKind::Corrupt`] error of the end of the central directory.
fn broken_end(why: &str) -> Error {
    Error::new(
        ErrorKind::Corrupt,
        format!("the end of the ZIP central directory is broken: {why}"),
    )
}

/// An entry of a [`ZipSource`], read and decompressed on demand. Its errors
/// carry an [`Error`] ([`Error::into_io`]): [`Error::carried_by`] takes it back.
pub(crate) struct ZipEntry<R> {
    body: Body<R>,
    /// The name of the part, for the errors.
    name: String,
    /// The CRC-32 of the bytes read so far.
    crc: Crc,
    /// The bytes read so far.
    len: u64,
    /// The CRC-32 and the uncompressed size in the central directory
    /// (APPNOTE 4.4.7, 4.4.9).
    expected_crc: u32,
    expected_len: u64,
}

/// The bytes of an entry as the archive stores them.
enum Body<R> {
    Stored(io::Take<SharedSource<R>>),
    Deflated(DeflateDecoder<io::Take<SharedSource<R>>>),
}

impl<R: Read + Seek> Read for ZipEntry<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = match &mut self.body {
            Body::Stored(body) => body.read(buf),
            Body::Deflated(body) => body.read(buf),
        };
        let read = read.map_err(|error| {
            if Error::carried_by(&error).is_some() {
                error
            } else {
                // Not from the source: the decoder found broken data.
                corrupt(&self.name, &format!("{error}")).into_io()
            }
        })?;
        let bytes = buf.get(..read).unwrap_or_default();
        self.crc.update(bytes);
        self.len = self.len.saturating_add(read as u64);
        let at_end = read == 0 && !buf.is_empty();
        if at_end && (self.len != self.expected_len || self.crc.sum() != self.expected_crc) {
            return Err(corrupt(
                &self.name,
                "its bytes do not match the size and the CRC-32 of the central directory",
            )
            .into_io());
        }
        Ok(read)
    }
}

/// A view of the source with its own position: each entry reads from where
/// it left off, whatever the others did in between.
struct SharedSource<R> {
    inner: Arc<Mutex<R>>,
    position: u64,
}

impl<R> Clone for SharedSource<R> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            position: self.position,
        }
    }
}

impl<R: Read + Seek> Read for SharedSource<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let read = inner
            .seek(SeekFrom::Start(self.position))
            .and_then(|_| inner.read(buf))
            .map_err(|error| Error::io("cannot read the ZIP archive", error).into_io())?;
        self.position = self.position.saturating_add(read as u64);
        Ok(read)
    }
}

impl<R: Read + Seek> Seek for SharedSource<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(_) => {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                Some(inner.seek(to)?)
            }
        };
        self.position = position
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

/// An error of the `zip` crate while reading the archive.
fn read_zip_error(error: zip::result::ZipError) -> Error {
    match error {
        zip::result::ZipError::Io(source) => Error::io("cannot read the ZIP archive", source),
        other => Error::new(
            ErrorKind::Corrupt,
            format!("the ZIP cannot be read: {other}"),
        ),
    }
}

/// An [`ErrorKind::Corrupt`] error on the part `name`.
fn corrupt(name: &str, why: &str) -> Error {
    Error::new(
        ErrorKind::Corrupt,
        format!("the ZIP entry is broken: {why}"),
    )
    .with_location(part(name))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn zip_of(entries: &[(&str, CompressionMethod, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, method, bytes) in entries {
            let options = SimpleFileOptions::DEFAULT.compression_method(*method);
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The [`Error`] of a failed read of a [`ZipEntry`], as the XML reader
    /// takes it back.
    fn entry_error(error: io::Error) -> Error {
        Error::carried_by(&error).unwrap_or_else(|| Error::io("cannot read", error))
    }

    fn read_entry(zip: &mut ZipSource<Cursor<Vec<u8>>>, name: &str) -> Result<Option<Vec<u8>>> {
        let Some(mut entry) = zip.entry(name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(entry_error)?;
        Ok(Some(bytes))
    }

    // APPNOTE 4.4.5: an entry is stored (0) or deflated (8).
    #[test]
    fn stored_and_deflated_entries_read_back() {
        let big = b"<row/>".repeat(20_000);
        let bytes = zip_of(&[
            ("a.xml", CompressionMethod::Stored, b"<a/>"),
            ("xl/b.xml", CompressionMethod::Deflated, &big),
        ]);
        let mut zip = ZipSource::new(Cursor::new(bytes)).unwrap();
        assert_eq!(read_entry(&mut zip, "a.xml").unwrap().unwrap(), b"<a/>");
        assert_eq!(read_entry(&mut zip, "xl/b.xml").unwrap().unwrap(), big);
        assert_eq!(read_entry(&mut zip, "c.xml").unwrap(), None);
    }

    // Spec §9.1, ECMA-376 Part 2 §6.2.2.3: part names match by ASCII
    // case-insensitive comparison, tolerating a leading slash and backslashes.
    #[test]
    fn part_names_are_tolerant() {
        let bytes = zip_of(&[
            ("XL/Worksheets/Sheet1.xml", CompressionMethod::Stored, b"1"),
            ("xl\\styles.xml", CompressionMethod::Stored, b"2"),
            ("/xl/workbook.xml", CompressionMethod::Stored, b"3"),
            ("xl/Ünicode.xml", CompressionMethod::Stored, b"4"),
        ]);
        let mut zip = ZipSource::new(Cursor::new(bytes)).unwrap();
        for (wanted, content) in [
            ("xl/worksheets/sheet1.xml", b"1"),
            ("/xl/worksheets/SHEET1.XML", b"1"),
            ("xl/styles.xml", b"2"),
            ("\\xl\\Styles.xml", b"2"),
            ("xl/workbook.xml", b"3"),
            ("xl/Ünicode.xml", b"4"),
        ] {
            assert_eq!(
                read_entry(&mut zip, wanted).unwrap().unwrap(),
                content,
                "{wanted}"
            );
        }
        // Only ASCII letters fold.
        assert_eq!(read_entry(&mut zip, "xl/ünicode.xml").unwrap(), None);
    }

    // Spec §9.1, ECMA-376 Part 2 §7.3.4–7.3.5: names compare with `%XX`
    // decoded on both sides, whether the ZIP stores UTF-8 or percent-encoding.
    #[test]
    fn percent_encoding_does_not_count() {
        let bytes = zip_of(&[
            ("xl/Fogli%20%C3%A9.xml", CompressionMethod::Stored, b"1"),
            ("xl/caffè.xml", CompressionMethod::Stored, b"2"),
            ("xl/100%.xml", CompressionMethod::Stored, b"3"),
        ]);
        let mut zip = ZipSource::new(Cursor::new(bytes)).unwrap();
        for (wanted, content) in [
            ("xl/Fogli é.xml", b"1"),
            ("xl/fogli%20%c3%a9.xml", b"1"),
            ("xl/caff%C3%A8.xml", b"2"),
            ("xl/caffè.xml", b"2"),
            ("xl/100%.xml", b"3"),
            ("xl/100%25.xml", b"3"),
        ] {
            assert_eq!(
                read_entry(&mut zip, wanted).unwrap().unwrap(),
                content,
                "{wanted}"
            );
        }
    }

    // ECMA-376 Part 2 §6.2.2.3: two parts with equivalent names are not
    // allowed, so the wanted part is ambiguous.
    #[test]
    fn equivalent_names_are_corrupt() {
        let bytes = zip_of(&[
            ("xl/workbook.xml", CompressionMethod::Stored, b"1"),
            ("xl/Workbook.xml", CompressionMethod::Stored, b"2"),
        ]);
        let mut zip = ZipSource::new(Cursor::new(bytes)).unwrap();
        let error = read_entry(&mut zip, "xl/workbook.xml").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    }

    /// The offset of the first `needle` in `haystack`.
    fn find(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap()
    }

    /// Sets the 16-bit field at `local` in the local header and at `central`
    /// in the central directory header of the only entry (APPNOTE 4.3.7,
    /// 4.3.12).
    fn patch_u16(bytes: &mut [u8], local: usize, central: usize, value: u16) {
        let central = find(bytes, b"PK\x01\x02") + central;
        bytes[local..local + 2].copy_from_slice(&value.to_le_bytes());
        bytes[central..central + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn error_of(bytes: Vec<u8>) -> Error {
        let mut zip = ZipSource::new(Cursor::new(bytes)).unwrap();
        read_entry(&mut zip, "a.xml").unwrap_err()
    }

    // Spec §8: an entry whose bytes do not match its CRC-32 (APPNOTE
    // 4.4.7) is a broken file.
    #[test]
    fn a_wrong_crc_is_corrupt() {
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Stored, b"hello")]);
        let data = find(&bytes, b"hello");
        bytes[data] = b'j';
        let error = error_of(bytes);
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("a.xml"));
    }

    // Spec §8: a truncated entry is a broken file.
    #[test]
    fn a_truncated_entry_is_corrupt() {
        let content = b"<row/>".repeat(1000);
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Deflated, &content)]);
        // APPNOTE 4.3.12: the compressed size is at offset 20.
        let size = find(&bytes, b"PK\x01\x02") + 20;
        bytes[size..size + 4].copy_from_slice(&10_u32.to_le_bytes());
        assert_eq!(error_of(bytes.clone()).kind(), ErrorKind::Corrupt);
        // A deflate stream that is not deflate.
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Stored, &[0xFF; 100])]);
        patch_u16(&mut bytes, 8, 10, 8);
        assert_eq!(error_of(bytes).kind(), ErrorKind::Corrupt);
    }

    // Spec §9.1: only stored and deflated entries can be read (APPNOTE
    // 4.4.5: 12 is bzip2).
    #[test]
    fn another_compression_method_is_corrupt() {
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Stored, b"hello")]);
        patch_u16(&mut bytes, 8, 10, 12);
        let error = error_of(bytes);
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("a.xml"));
    }

    // Spec §9.1: an entry with the encryption flag (APPNOTE 4.4.4, bit 0) is
    // encrypted.
    #[test]
    fn an_encrypted_entry_is_encrypted() {
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Stored, b"hello")]);
        patch_u16(&mut bytes, 6, 8, 1);
        let error = error_of(bytes);
        assert_eq!(error.kind(), ErrorKind::Encrypted);
        assert_eq!(error.location().part(), Some("a.xml"));
    }

    /// A source that fails every read once `fail` is set.
    struct Failing {
        inner: Cursor<Vec<u8>>,
        fail: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                Err(io::Error::other("the disk is gone"))
            } else {
                self.inner.read(buf)
            }
        }
    }

    impl Seek for Failing {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    // Spec §8: a source that cannot be read is Io, not a broken file.
    #[test]
    fn a_failing_source_is_io() {
        for method in [CompressionMethod::Stored, CompressionMethod::Deflated] {
            let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let source = Failing {
                inner: Cursor::new(zip_of(&[("a.xml", method, b"hello")])),
                fail: Arc::clone(&fail),
            };
            let mut zip = ZipSource::new(source).unwrap();
            let mut entry = zip.entry("a.xml").unwrap().unwrap();
            fail.store(true, std::sync::atomic::Ordering::Relaxed);
            let error = entry_error(entry.read_to_end(&mut Vec::new()).unwrap_err());
            assert_eq!(error.kind(), ErrorKind::Io, "{method:?}");
        }
    }

    // Spec §9.1: a Sheet and the Shared Strings Table are read at the same
    // time, so two open entries each keep their own position.
    #[test]
    fn two_entries_read_alternately() {
        let sheet = b"<c/>".repeat(10_000);
        let strings = b"<si/>".repeat(10_000);
        let bytes = zip_of(&[
            ("sheet.xml", CompressionMethod::Deflated, &sheet),
            ("strings.xml", CompressionMethod::Stored, &strings),
        ]);
        let mut zip = ZipSource::new(Cursor::new(bytes)).unwrap();
        let mut first = zip.entry("sheet.xml").unwrap().unwrap();
        let mut second = zip.entry("strings.xml").unwrap().unwrap();
        let (mut read_first, mut read_second) = (Vec::new(), Vec::new());
        let mut buf = [0; 1000];
        loop {
            let a = first.read(&mut buf).unwrap();
            read_first.extend_from_slice(&buf[..a]);
            let b = second.read(&mut buf).unwrap();
            read_second.extend_from_slice(&buf[..b]);
            if a == 0 && b == 0 {
                break;
            }
        }
        assert_eq!(read_first, sheet);
        assert_eq!(read_second, strings);
    }

    /// An end of central directory record (APPNOTE 4.3.16) on one disk.
    fn end_record(entries: u16, size: u32, start: u32, comment: &[u8]) -> Vec<u8> {
        let mut record = b"PK\x05\x06\0\0\0\0".to_vec();
        record.extend(entries.to_le_bytes());
        record.extend(entries.to_le_bytes());
        record.extend(size.to_le_bytes());
        record.extend(start.to_le_bytes());
        record.extend(u16::try_from(comment.len()).unwrap().to_le_bytes());
        record.extend(comment);
        record
    }

    /// A Zip64 end of central directory record (APPNOTE 4.3.14) on one disk.
    fn zip64_record(entries: u64, size: u64, start: u64) -> Vec<u8> {
        let mut record = b"PK\x06\x06".to_vec();
        record.extend(44_u64.to_le_bytes());
        record.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        record.extend(entries.to_le_bytes());
        record.extend(entries.to_le_bytes());
        record.extend(size.to_le_bytes());
        record.extend(start.to_le_bytes());
        record
    }

    /// A Zip64 end of central directory locator (APPNOTE 4.3.15) of the
    /// record at `at`, on one disk.
    fn zip64_locator(at: u64) -> Vec<u8> {
        let mut locator = b"PK\x06\x07\0\0\0\0".to_vec();
        locator.extend(at.to_le_bytes());
        locator.extend(1_u32.to_le_bytes());
        locator
    }

    fn candidates_of(bytes: Vec<u8>) -> Vec<u64> {
        end_candidates(&mut Cursor::new(bytes)).unwrap()
    }

    fn end_of(bytes: Vec<u8>, at: u64) -> Result<End> {
        read_end(&mut Cursor::new(bytes), at)
    }

    // APPNOTE 4.3.6, 4.3.16: the central directory comes right before the
    // end record, which says where it starts and how long it is.
    #[test]
    fn the_end_of_a_written_archive_is_found() {
        let mut zip = crate::zip_archive::ZipArchive::new(Vec::new());
        zip.add_stored_entry("a.xml", b"<a/>").unwrap();
        zip.add_stored_entry("b.xml", b"<b/>").unwrap();
        let bytes = zip.finish().unwrap();
        let at = bytes.len() as u64 - 22;
        let start = find(&bytes, b"PK\x01\x02") as u64;
        assert_eq!(candidates_of(bytes.clone()), [at]);
        let end = end_of(bytes, at).unwrap();
        assert_eq!(
            end,
            End {
                entries: 2,
                start,
                size: at - start,
                limit: at,
            }
        );
    }

    // Spec §9.1: first the records whose comment ends at the end of the
    // file, then the others, each group from the end backward.
    #[test]
    fn whole_records_come_first_then_the_rest_backward() {
        // A record inside the comment of another, after a stray one.
        let inner = end_record(0, 0, 0, b"");
        let mut bytes = end_record(0, 0, 0, b"");
        bytes.extend(end_record(0, 0, 0, &inner));
        let len = bytes.len() as u64;
        assert_eq!(candidates_of(bytes), [len - 22, len - 44, len - 66]);
        // A whole record farther from the end than a stray one.
        let mut bytes = end_record(0, 0, 0, &[b'x'; 27]);
        bytes.truncate(22);
        bytes.extend(end_record(0, 0, 0, b""));
        bytes.extend(b"junk!");
        assert_eq!(candidates_of(bytes), [0, 22]);
    }

    // APPNOTE 4.3.16: a record and its comment take at most 22 + 65,535
    // bytes, so a signature before them is not a record.
    #[test]
    fn only_the_last_65557_bytes_have_candidates() {
        let bytes = end_record(0, 0, 0, &vec![b'x'; 0xFFFF]);
        assert_eq!(candidates_of(bytes.clone()), [0]);
        let mut bytes = bytes;
        bytes.push(b'x');
        assert_eq!(candidates_of(bytes), Vec::<u64>::new());
        assert_eq!(candidates_of(b"PK\x05\x06".to_vec()), Vec::<u64>::new());
    }

    // APPNOTE 4.3.14, 4.3.15, 4.4.1.4: with a locator right before the end
    // record, the values come from the Zip64 record, and the central
    // directory ends where that record starts.
    #[test]
    fn a_zip64_end_takes_the_values_of_its_record() {
        let mut bytes = vec![0; 10];
        bytes.extend(zip64_record(70_000, 9, 1));
        bytes.extend(zip64_locator(10));
        bytes.extend(end_record(0xFFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, b""));
        let at = bytes.len() as u64 - 22;
        let expected = End {
            entries: 70_000,
            start: 1,
            size: 9,
            limit: 10,
        };
        assert_eq!(end_of(bytes.clone(), at).unwrap(), expected);
        // Spec §9.1: with data before the archive the locator points too
        // early; the record right before it counts.
        let mut moved = vec![0; 7];
        moved.extend(bytes);
        let expected = End {
            limit: 17,
            ..expected
        };
        assert_eq!(end_of(moved, at + 7).unwrap(), expected);
    }

    // Spec §9.1: an archive on several disks, or a locator without its
    // record, cannot be read.
    #[test]
    fn broken_ends_are_corrupt() {
        let mut several_disks = end_record(0, 0, 0, b"");
        several_disks[4] = 1;
        let mut zip64_several_disks = zip64_record(1, 0, 0);
        zip64_several_disks[16] = 1;
        zip64_several_disks.extend(zip64_locator(0));
        zip64_several_disks.extend(end_record(0, 0, 0, b""));
        let mut no_record = vec![0; 56];
        no_record.extend(zip64_locator(0));
        no_record.extend(end_record(0, 0, 0, b""));
        for bytes in [several_disks, zip64_several_disks, no_record] {
            let at = bytes.len() as u64 - 22;
            assert_eq!(end_of(bytes, at).unwrap_err().kind(), ErrorKind::Corrupt);
        }
        // A record cut by the end of the file.
        let error = end_of(b"PK\x05\x06\0\0".to_vec(), 0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }
}
