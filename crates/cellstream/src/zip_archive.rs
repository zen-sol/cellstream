//! The private ZIP writer of xlsx and ods: with
//! [`zip_source`](crate::zip_source) for reading, the only module that knows
//! the `zip` crate (spec §4.6).
//!
//! Streaming to a plain [`Write`] with data descriptors, one entry at a time,
//! deflate at the default level, every timestamp 1980-01-01 00:00 and never
//! Zip64 for an entry: the caller asks [`ZipArchive::check_room`] before
//! writing, so no entry reaches 4 GiB uncompressed (spec §9.1).

use std::io::Write;

use zip::write::{SimpleFileOptions, StreamWriter};
use zip::{CompressionMethod, PreparedZipFile, ZipWriter};

use crate::{Error, ErrorKind, Location, Result};

/// The most uncompressed bytes in one entry: 4 GiB less one byte, since
/// `0xFFFF_FFFF` in a size field means Zip64 (APPNOTE 4.4.8, 4.5.3).
pub(crate) const MAX_ENTRY_LEN: u64 = 0xFFFF_FFFE;

/// A ZIP archive written to `W` one entry at a time.
pub(crate) struct ZipArchive<W: Write> {
    /// Boxed: the writer and its deflate state take kilobytes.
    zip: Box<ZipWriter<StreamWriter<W>>>,
    /// The name of the open entry.
    entry: Option<String>,
    /// The uncompressed bytes written to the open entry.
    entry_len: u64,
}

impl<W: Write> ZipArchive<W> {
    /// An empty archive that writes to `sink`.
    pub(crate) fn new(sink: W) -> Self {
        Self {
            zip: Box::new(ZipWriter::new_stream(sink)),
            entry: None,
            entry_len: 0,
        }
    }

    /// Closes the open entry, if any, and opens the entry `name`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if writing fails or `name` is already in the archive.
    pub(crate) fn start_entry(&mut self, name: &str) -> Result<()> {
        // `SimpleFileOptions::DEFAULT`, unlike `default()`, never reads the
        // clock: its timestamp is 1980-01-01 00:00 (`DateTime::DEFAULT`).
        let options = SimpleFileOptions::DEFAULT
            .compression_method(CompressionMethod::Deflated)
            .large_file(false);
        self.zip
            .start_file(name, options)
            .map_err(|source| zip_error(name, source))?;
        self.entry = Some(name.to_owned());
        self.entry_len = 0;
        Ok(())
    }

    /// Closes the open entry, if any, and adds the entry `name` holding
    /// `bytes` without compression and without a data descriptor, its CRC and
    /// sizes in the local header: the `mimetype` of ODF 1.4 Part 2 §3.3,
    /// which LibreOffice cannot open with a data descriptor (6.16a).
    ///
    /// # Errors
    ///
    /// As [`start_entry`](Self::start_entry).
    pub(crate) fn add_stored_entry(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        // External attributes of 0 give no Unix mode, so the crate writes no
        // data descriptor even to a stream; a prepared entry knows its CRC
        // and sizes before its local header.
        let options = SimpleFileOptions::DEFAULT
            .compression_method(CompressionMethod::Stored)
            .external_attributes(0)
            .large_file(false);
        PreparedZipFile::from_data(name, options, bytes)
            .and_then(|prepared| self.zip.add_prepared_file(prepared))
            .map_err(|source| zip_error(name, source))?;
        self.entry = None;
        self.entry_len = 0;
        Ok(())
    }

    /// Checks that `len` more bytes fit in the open entry.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] if the entry would reach 4 GiB
    /// uncompressed; nothing is written.
    pub(crate) fn check_room(&self, len: usize) -> Result<()> {
        let fits = u64::try_from(len)
            .ok()
            .and_then(|len| self.entry_len.checked_add(len))
            .is_some_and(|total| total <= MAX_ENTRY_LEN);
        if fits {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::LimitExceeded,
                "the part would reach 4 GiB uncompressed, the most without Zip64",
            )
            .with_location(part(self.entry.as_deref().unwrap_or_default())))
        }
    }

    /// Writes `bytes` to the open entry.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] as [`check_room`](Self::check_room),
    /// with nothing written; [`ErrorKind::Io`] if no entry is open or
    /// writing fails. After an `Io` error the archive is unusable.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.check_room(bytes.len())?;
        let name = self.entry.as_deref().unwrap_or_default();
        self.zip.write_all(bytes).map_err(|source| {
            Error::io("cannot write the ZIP archive", source).with_location(part(name))
        })?;
        // `check_room` proved the sum fits.
        self.entry_len += bytes.len() as u64;
        Ok(())
    }

    /// Closes the open entry, writes the central directory and returns the
    /// sink.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if writing fails.
    pub(crate) fn finish(self) -> Result<W> {
        let stream = self.zip.finish().map_err(|source| zip_error("", source))?;
        Ok(stream.into_inner())
    }
}

/// The [`Location`] of the part `name`, or none for an empty name.
pub(crate) fn part(name: &str) -> Location {
    if name.is_empty() {
        Location::default()
    } else {
        Location::default().with_part(name)
    }
}

/// An [`ErrorKind::Io`] error of the `zip` crate while on the part `name`.
fn zip_error(name: &str, source: zip::result::ZipError) -> Error {
    Error::new(ErrorKind::Io, "cannot write the ZIP archive")
        .with_source(source)
        .with_location(part(name))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::*;

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = ZipArchive::new(Vec::new());
        for (name, bytes) in entries {
            archive.start_entry(name).unwrap();
            archive.write(bytes).unwrap();
        }
        archive.finish().unwrap()
    }

    fn read_back(bytes: Vec<u8>) -> Vec<(String, Vec<u8>)> {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut entry = zip.by_index(i).unwrap();
                let mut content = Vec::new();
                entry.read_to_end(&mut content).unwrap();
                (entry.name().unwrap().into_owned(), content)
            })
            .collect()
    }

    #[test]
    fn entries_read_back_in_order() {
        let big = vec![b'a'; 100_000];
        let bytes = archive(&[("xl/b.xml", b"<b/>"), ("a.xml", &big)]);
        let entries = read_back(bytes);
        assert_eq!(entries[0], ("xl/b.xml".to_owned(), b"<b/>".to_vec()));
        assert_eq!(entries[1], ("a.xml".to_owned(), big));
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn entries_are_deflated_with_the_dos_epoch() {
        let bytes = archive(&[("a.xml", b"<a/>")]);
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let entry = zip.by_index(0).unwrap();
        assert_eq!(entry.compression(), CompressionMethod::Deflated);
        let time = entry.last_modified().unwrap();
        assert_eq!(
            (
                time.year(),
                time.month(),
                time.day(),
                time.hour(),
                time.minute()
            ),
            (1980, 1, 1, 0, 0)
        );
    }

    #[test]
    fn same_input_same_bytes() {
        let entries: &[(&str, &[u8])] = &[("a.xml", b"<a/>"), ("b.xml", b"<b>text</b>")];
        assert_eq!(archive(entries), archive(entries));
    }

    #[test]
    fn empty_entry_reads_back_empty() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("empty.xml").unwrap();
        let entries = read_back(zip.finish().unwrap());
        assert_eq!(entries, [("empty.xml".to_owned(), Vec::new())]);
    }

    #[test]
    fn duplicate_name_is_io() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("a.xml").unwrap();
        assert_eq!(zip.start_entry("a.xml").unwrap_err().kind(), ErrorKind::Io);
    }

    #[test]
    fn write_without_entry_is_io() {
        let mut zip = ZipArchive::new(Vec::new());
        assert_eq!(zip.write(b"x").unwrap_err().kind(), ErrorKind::Io);
    }

    #[test]
    fn entry_stops_one_byte_before_4_gib() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("xl/worksheets/sheet1.xml").unwrap();
        zip.entry_len = MAX_ENTRY_LEN - 3;
        zip.check_room(3).unwrap();
        let error = zip.check_room(4).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(error.location().part(), Some("xl/worksheets/sheet1.xml"));
        assert_eq!(
            zip.write(b"abcd").unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
    }

    #[test]
    fn a_new_entry_starts_from_zero() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("a.xml").unwrap();
        zip.entry_len = MAX_ENTRY_LEN;
        zip.start_entry("b.xml").unwrap();
        zip.check_room(1).unwrap();
    }
}
