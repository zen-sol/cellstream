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
}
