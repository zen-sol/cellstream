//! The private ZIP writer of xlsx and ods, our own since the `zip` crate
//! cannot take an entry already deflated (#42); reading goes through
//! [`zip_source`](crate::zip_source) and the crate (spec §4.6).
//!
//! Streaming to a plain [`Write`], one entry at a time (APPNOTE 6.3.10):
//! every entry but the stored `mimetype` is deflated at the default level
//! with a data descriptor, every timestamp is 1980-01-01 00:00, and no entry
//! uses Zip64: the caller asks [`ZipArchive::check_room`] before writing, so
//! none reaches 4 GiB uncompressed (spec §9.1). Only an archive past 4 GiB
//! ends with the Zip64 records (APPNOTE 4.4.1.4).

use std::io::{self, Read, Write};

use crc32fast::Hasher;
use flate2::Compression;
use flate2::write::DeflateEncoder;

use crate::{Error, ErrorKind, Location, Result};

/// The most uncompressed bytes in one entry: 4 GiB less one byte, since
/// `0xFFFF_FFFF` in a size field means Zip64 (APPNOTE 4.4.8, 4.5.3).
pub(crate) const MAX_ENTRY_LEN: u64 = 0xFFFF_FFFE;

/// A 4-byte field that does not fit: the value is in the Zip64 records
/// (APPNOTE 4.4.1.4).
const FULL_32: u32 = 0xFFFF_FFFF;
/// A 2-byte field that does not fit, as [`FULL_32`].
const FULL_16: u16 = 0xFFFF;
/// The DOS date 1980-01-01 (APPNOTE 4.4.6): day 1, month 1, year 0; the
/// time 00:00 is zero.
const DOS_DATE: u16 = (1 << 5) | 1;
/// Bit 3 of the general purpose flag: a data descriptor follows the data
/// with its CRC and sizes (APPNOTE 4.4.4).
const DATA_DESCRIPTOR: u16 = 1 << 3;
/// The compression methods (APPNOTE 4.4.5).
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
/// The versions needed to extract (APPNOTE 4.4.3.2), host MS-DOS (0) in
/// the version made by.
const VERSION_STORED: u16 = 10;
const VERSION_DEFLATED: u16 = 20;
const VERSION_ZIP64: u16 = 45;

/// A ZIP archive written to `W` one entry at a time.
pub(crate) struct ZipArchive<W: Write> {
    sink: Sink<W>,
    /// The entries closed, for the central directory: one per part.
    entries: Vec<Record>,
    /// The open entry, its CRC and sizes still unknown.
    entry: Option<Record>,
    /// The uncompressed bytes written to the open entry.
    entry_len: u64,
    /// The CRC-32 of the open entry.
    crc: Hasher,
    /// Where the data of the open entry starts.
    data_start: u64,
}

/// Where the archive goes: straight to the sink between entries, through
/// the compressor inside one.
enum Sink<W: Write> {
    Plain(Counted<W>),
    /// Boxed: the deflate state takes kilobytes.
    Deflating(Box<DeflateEncoder<Counted<W>>>),
    /// After a write that failed half way.
    Broken,
}

/// A writer that counts its bytes: the offsets of the archive.
struct Counted<W> {
    inner: W,
    len: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.len += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// An entry as the central directory needs it (APPNOTE 4.3.12).
struct Record {
    name: String,
    method: u16,
    flags: u16,
    crc: u32,
    compressed: u32,
    len: u32,
    /// The offset of its local header.
    offset: u64,
}

impl<W: Write> ZipArchive<W> {
    /// An empty archive that writes to `sink`.
    pub(crate) fn new(sink: W) -> Self {
        Self {
            sink: Sink::Plain(Counted {
                inner: sink,
                len: 0,
            }),
            entries: Vec::new(),
            entry: None,
            entry_len: 0,
            crc: Hasher::new(),
            data_start: 0,
        }
    }

    /// Closes the open entry, if any, and opens the entry `name`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if writing fails or `name` is already in the archive.
    pub(crate) fn start_entry(&mut self, name: &str) -> Result<()> {
        let offset = self.start(name)?;
        let header = local_header(name, DEFLATED, DATA_DESCRIPTOR, 0, 0);
        let out = self.plain(name)?;
        out.write_all(&header).map_err(|e| write_error(name, e))?;
        self.data_start = out.len;
        let Sink::Plain(out) = std::mem::replace(&mut self.sink, Sink::Broken) else {
            unreachable!("`plain` proved the sink plain");
        };
        self.sink = Sink::Deflating(Box::new(DeflateEncoder::new(out, Compression::default())));
        self.entry = Some(Record {
            name: name.to_owned(),
            method: DEFLATED,
            flags: DATA_DESCRIPTOR,
            crc: 0,
            compressed: 0,
            len: 0,
            offset,
        });
        self.entry_len = 0;
        self.crc = Hasher::new();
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
        let offset = self.start(name)?;
        let len = u32::try_from(bytes.len()).map_err(|_| too_big(name))?;
        let crc = crc32fast::hash(bytes);
        let header = local_header(name, STORED, 0, crc, len);
        let out = self.plain(name)?;
        out.write_all(&header)
            .and_then(|()| out.write_all(bytes))
            .map_err(|e| write_error(name, e))?;
        self.entries.push(Record {
            name: name.to_owned(),
            method: STORED,
            flags: 0,
            crc,
            compressed: len,
            len,
            offset,
        });
        Ok(())
    }

    /// Closes the open entry, if any, and adds the entry `name` holding
    /// `head` and then the `rest_len` bytes that `rest` holds compressed, a
    /// [`Deflated`] stream already finished with CRC `rest_crc`.
    ///
    /// `head` ends with a sync flush, an empty stored block that is not the
    /// last (RFC 1951 3.2.3, 3.2.4), so the stream of `rest` follows on a
    /// byte boundary; it starts from an empty window, so it never refers
    /// back to `head`. Nothing is compressed twice (#42).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] if the entry would reach 4 GiB
    /// uncompressed, with nothing written; [`ErrorKind::Io`] as
    /// [`start_entry`](Self::start_entry), or if reading `rest` fails.
    pub(crate) fn add_deflated_entry(
        &mut self,
        name: &str,
        head: &[u8],
        mut rest: impl Read,
        rest_crc: &Hasher,
        rest_len: u64,
    ) -> Result<()> {
        let len = (head.len() as u64)
            .checked_add(rest_len)
            .filter(|&len| len <= MAX_ENTRY_LEN)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::LimitExceeded,
                    "the part would reach 4 GiB uncompressed, the most without Zip64",
                )
                .with_location(part(name))
            })?;
        let mut crc = Hasher::new();
        crc.update(head);
        crc.combine(rest_crc);
        let mut deflated_head = DeflateEncoder::new(Vec::new(), Compression::default());
        // `flush` is a sync flush in `flate2`.
        deflated_head
            .write_all(head)
            .and_then(|()| deflated_head.flush())
            .map_err(|e| write_error(name, e))?;
        let deflated_head = std::mem::take(deflated_head.get_mut());
        let offset = self.start(name)?;
        let header = local_header(name, DEFLATED, DATA_DESCRIPTOR, 0, 0);
        let out = self.plain(name)?;
        let data_start = out.len + header.len() as u64;
        let copied = out
            .write_all(&header)
            .and_then(|()| out.write_all(&deflated_head))
            .and_then(|()| io::copy(&mut rest, out));
        if let Err(source) = copied {
            self.sink = Sink::Broken;
            return Err(write_error(name, source));
        }
        let entry = Record {
            name: name.to_owned(),
            method: DEFLATED,
            flags: DATA_DESCRIPTOR,
            crc: crc.finalize(),
            compressed: fit_32(out.len - data_start).ok_or_else(|| too_big(name))?,
            len: fit_32(len).ok_or_else(|| too_big(name))?,
            offset,
        };
        out.write_all(&data_descriptor(&entry))
            .map_err(|e| write_error(name, e))?;
        self.entries.push(entry);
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
            .with_location(part(self.entry.as_ref().map_or("", |entry| &entry.name))))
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
        let name = self.entry.as_ref().map_or("", |entry| &entry.name);
        let Sink::Deflating(out) = &mut self.sink else {
            return Err(unusable(name, "no entry is open"));
        };
        let written = out.write_all(bytes);
        if let Err(source) = written {
            self.sink = Sink::Broken;
            return Err(write_error(name, source));
        }
        self.crc.update(bytes);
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
    pub(crate) fn finish(mut self) -> Result<W> {
        self.close_entry()?;
        // Not `plain`, which would borrow `entries` too.
        let Sink::Plain(out) = &mut self.sink else {
            return Err(unusable("", "an earlier write failed"));
        };
        let start = out.len;
        for entry in &self.entries {
            out.write_all(&central_header(entry))
                .map_err(|e| write_error("", e))?;
        }
        let size = out.len - start;
        let end = out.len;
        let count = self.entries.len();
        let count_16 = u16::try_from(count).ok().filter(|&n| n != FULL_16);
        let size_32 = fit_32(size);
        let start_32 = fit_32(start);
        let mut tail = Vec::new();
        if count_16.is_none() || size_32.is_none() || start_32.is_none() {
            // APPNOTE 4.3.14 Zip64 end of central directory record: 44
            // bytes after the size field, then 4.3.15 its locator.
            tail.extend(0x0606_4b50_u32.to_le_bytes());
            tail.extend(44_u64.to_le_bytes());
            tail.extend(VERSION_ZIP64.to_le_bytes());
            tail.extend(VERSION_ZIP64.to_le_bytes());
            tail.extend([0; 8]);
            tail.extend((count as u64).to_le_bytes());
            tail.extend((count as u64).to_le_bytes());
            tail.extend(size.to_le_bytes());
            tail.extend(start.to_le_bytes());
            tail.extend(0x0706_4b50_u32.to_le_bytes());
            tail.extend(0_u32.to_le_bytes());
            tail.extend(end.to_le_bytes());
            tail.extend(1_u32.to_le_bytes());
        }
        // APPNOTE 4.3.16 End of central directory record.
        let count_16 = count_16.unwrap_or(FULL_16);
        tail.extend(0x0605_4b50_u32.to_le_bytes());
        tail.extend([0; 4]);
        tail.extend(count_16.to_le_bytes());
        tail.extend(count_16.to_le_bytes());
        tail.extend(size_32.unwrap_or(FULL_32).to_le_bytes());
        tail.extend(start_32.unwrap_or(FULL_32).to_le_bytes());
        tail.extend(0_u16.to_le_bytes());
        out.write_all(&tail).map_err(|e| write_error("", e))?;
        let Sink::Plain(out) = self.sink else {
            unreachable!("`plain` proved the sink plain");
        };
        Ok(out.inner)
    }

    /// Closes the open entry and checks that `name` is new; returns where
    /// its local header goes.
    fn start(&mut self, name: &str) -> Result<u64> {
        self.close_entry()?;
        if self.entries.iter().any(|entry| entry.name == name) {
            return Err(unusable(name, "the part is already in the archive"));
        }
        if u16::try_from(name.len()).is_err() {
            return Err(unusable(name, "the part name is too long"));
        }
        Ok(self.plain(name)?.len)
    }

    /// The sink between entries.
    fn plain(&mut self, name: &str) -> Result<&mut Counted<W>> {
        match &mut self.sink {
            Sink::Plain(out) => Ok(out),
            Sink::Deflating(_) => Err(unusable(name, "an entry is open")),
            Sink::Broken => Err(unusable(name, "an earlier write failed")),
        }
    }

    /// Ends the deflate stream of the open entry, if any, and writes its
    /// data descriptor (APPNOTE 4.3.9).
    fn close_entry(&mut self) -> Result<()> {
        let Some(mut entry) = self.entry.take() else {
            return Ok(());
        };
        let name = entry.name.as_str();
        let Sink::Deflating(out) = std::mem::replace(&mut self.sink, Sink::Broken) else {
            return Err(unusable(name, "an earlier write failed"));
        };
        let mut out = out.finish().map_err(|e| write_error(name, e))?;
        entry.compressed = fit_32(out.len - self.data_start).ok_or_else(|| too_big(name))?;
        entry.len = fit_32(self.entry_len).ok_or_else(|| too_big(name))?;
        entry.crc = self.crc.clone().finalize();
        out.write_all(&data_descriptor(&entry))
            .map_err(|e| write_error(name, e))?;
        self.sink = Sink::Plain(out);
        self.entries.push(entry);
        Ok(())
    }
}

/// A raw deflate stream (RFC 1951) at the default level, with the CRC-32 of
/// what it holds: an entry compressed ahead of
/// [`ZipArchive::add_deflated_entry`], the body of the ods `content.xml`.
pub(crate) struct Deflated<W: Write> {
    encoder: DeflateEncoder<W>,
    crc: Hasher,
}

impl<W: Write> Deflated<W> {
    /// An empty stream that writes to `sink`.
    pub(crate) fn new(sink: W) -> Self {
        Self {
            encoder: DeflateEncoder::new(sink, Compression::default()),
            crc: Hasher::new(),
        }
    }

    /// Compresses `bytes` into the stream.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.encoder.write_all(bytes)?;
        self.crc.update(bytes);
        Ok(())
    }

    /// Ends the stream with its last block and returns the sink and the CRC.
    pub(crate) fn finish(self) -> io::Result<(W, Hasher)> {
        Ok((self.encoder.finish()?, self.crc))
    }
}

/// APPNOTE 4.3.9 Data descriptor, with its signature (4.3.9.4).
fn data_descriptor(entry: &Record) -> Vec<u8> {
    let mut descriptor = Vec::with_capacity(16);
    descriptor.extend(0x0807_4b50_u32.to_le_bytes());
    descriptor.extend(entry.crc.to_le_bytes());
    descriptor.extend(entry.compressed.to_le_bytes());
    descriptor.extend(entry.len.to_le_bytes());
    descriptor
}

/// APPNOTE 4.3.7 Local file header, without extra field.
fn local_header(name: &str, method: u16, flags: u16, crc: u32, len: u32) -> Vec<u8> {
    let version = if method == STORED {
        VERSION_STORED
    } else {
        VERSION_DEFLATED
    };
    let mut header = Vec::with_capacity(30 + name.len());
    header.extend(0x0403_4b50_u32.to_le_bytes());
    header.extend(version.to_le_bytes());
    header.extend(flags.to_le_bytes());
    header.extend(method.to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(DOS_DATE.to_le_bytes());
    header.extend(crc.to_le_bytes());
    header.extend(len.to_le_bytes());
    header.extend(len.to_le_bytes());
    header.extend(name_len(name).to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(name.as_bytes());
    header
}

/// APPNOTE 4.3.12 Central directory header, with the Zip64 extra field
/// (4.5.3) holding only the offset when it does not fit in 4 bytes.
fn central_header(entry: &Record) -> Vec<u8> {
    let offset = fit_32(entry.offset);
    let version = match (offset, entry.method) {
        (None, _) => VERSION_ZIP64,
        (Some(_), STORED) => VERSION_STORED,
        (Some(_), _) => VERSION_DEFLATED,
    };
    let extra_len: u16 = if offset.is_some() { 0 } else { 12 };
    let mut header = Vec::with_capacity(46 + entry.name.len() + 12);
    header.extend(0x0201_4b50_u32.to_le_bytes());
    header.extend(version.to_le_bytes());
    header.extend(version.to_le_bytes());
    header.extend(entry.flags.to_le_bytes());
    header.extend(entry.method.to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(DOS_DATE.to_le_bytes());
    header.extend(entry.crc.to_le_bytes());
    header.extend(entry.compressed.to_le_bytes());
    header.extend(entry.len.to_le_bytes());
    header.extend(name_len(&entry.name).to_le_bytes());
    header.extend(extra_len.to_le_bytes());
    // Comment length, disk number start, internal and external attributes.
    header.extend([0; 2 + 2 + 2 + 4]);
    header.extend(offset.unwrap_or(FULL_32).to_le_bytes());
    header.extend(entry.name.as_bytes());
    if offset.is_none() {
        header.extend(1_u16.to_le_bytes());
        header.extend(8_u16.to_le_bytes());
        header.extend(entry.offset.to_le_bytes());
    }
    header
}

/// The length of a part name, checked in [`ZipArchive::start`].
fn name_len(name: &str) -> u16 {
    u16::try_from(name.len()).unwrap_or(u16::MAX)
}

/// `n` as a 4-byte field, unless it needs Zip64 (APPNOTE 4.4.1.4).
fn fit_32(n: u64) -> Option<u32> {
    u32::try_from(n).ok().filter(|&n| n != FULL_32)
}

/// The [`Location`] of the part `name`, or none for an empty name.
pub(crate) fn part(name: &str) -> Location {
    if name.is_empty() {
        Location::default()
    } else {
        Location::default().with_part(name)
    }
}

/// An [`ErrorKind::Io`] error from the sink while on the part `name`.
fn write_error(name: &str, source: io::Error) -> Error {
    Error::io("cannot write the ZIP archive", source).with_location(part(name))
}

/// An [`ErrorKind::Io`] error of an archive that cannot go on: `why`.
fn unusable(name: &str, why: &str) -> Error {
    Error::new(
        ErrorKind::Io,
        format!("cannot write the ZIP archive: {why}"),
    )
    .with_location(part(name))
}

/// The part `name` does not fit in 4 GiB.
fn too_big(name: &str) -> Error {
    Error::new(
        ErrorKind::LimitExceeded,
        "the part reached 4 GiB, the most without Zip64",
    )
    .with_location(part(name))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use zip::CompressionMethod;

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
    fn stored_entry_has_its_sizes_in_the_local_header() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.add_stored_entry("mimetype", b"abc").unwrap();
        zip.start_entry("a.xml").unwrap();
        zip.write(b"<a/>").unwrap();
        let bytes = zip.finish().unwrap();
        // APPNOTE 4.3.7: flags 0, method 0, then CRC, sizes 3 and 3, name
        // length 8, no extra field; the data right after the name.
        assert_eq!(&bytes[6..10], [0, 0, 0, 0]);
        assert_eq!(&bytes[14..18], crc32fast::hash(b"abc").to_le_bytes());
        assert_eq!(&bytes[18..30], [3, 0, 0, 0, 3, 0, 0, 0, 8, 0, 0, 0]);
        assert_eq!(&bytes[30..41], b"mimetypeabc");
        let entries = read_back(bytes);
        assert_eq!(entries[0], ("mimetype".to_owned(), b"abc".to_vec()));
        assert_eq!(entries[1], ("a.xml".to_owned(), b"<a/>".to_vec()));
    }

    #[test]
    fn deflated_entry_is_its_head_then_the_rest() {
        let text: Vec<u8> = (0..200_000_u32).flat_map(u32::to_le_bytes).collect();
        let mut rest = Deflated::new(Vec::new());
        rest.write(&text).unwrap();
        rest.write(b"</a>").unwrap();
        let (deflated, crc) = rest.finish().unwrap();
        let mut zip = ZipArchive::new(Vec::new());
        zip.add_stored_entry("mimetype", b"m").unwrap();
        zip.add_deflated_entry("a.xml", b"<a>", &deflated[..], &crc, text.len() as u64 + 4)
            .unwrap();
        zip.start_entry("b.xml").unwrap();
        zip.write(b"<b/>").unwrap();
        let entries = read_back(zip.finish().unwrap());
        let mut whole = b"<a>".to_vec();
        whole.extend(&text);
        whole.extend(b"</a>");
        assert_eq!(entries[1], ("a.xml".to_owned(), whole));
        assert_eq!(entries[2], ("b.xml".to_owned(), b"<b/>".to_vec()));
    }

    #[test]
    fn deflated_entry_stops_one_byte_before_4_gib() {
        let (deflated, crc) = Deflated::new(Vec::new()).finish().unwrap();
        let mut zip = ZipArchive::new(Vec::new());
        let error = zip
            .add_deflated_entry("content.xml", b"<", &deflated[..], &crc, MAX_ENTRY_LEN)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
        zip.add_deflated_entry("content.xml", b"", &deflated[..], &crc, MAX_ENTRY_LEN)
            .unwrap();
    }

    #[test]
    fn archive_past_4_gib_ends_with_zip64() {
        const BASE: u64 = 5 << 30;
        let mut zip = ZipArchive::new(Vec::new());
        let Sink::Plain(out) = &mut zip.sink else {
            unreachable!()
        };
        // As if 5 GiB of entries came before.
        out.len = BASE;
        zip.start_entry("a.xml").unwrap();
        zip.write(b"<a/>").unwrap();
        let bytes = zip.finish().unwrap();
        let at = |signature: u32| {
            bytes
                .windows(4)
                .position(|w| w == signature.to_le_bytes())
                .unwrap()
        };
        let field = |at: usize, len: usize| {
            let mut buf = [0; 8];
            buf[..len].copy_from_slice(&bytes[at..at + len]);
            u64::from_le_bytes(buf)
        };
        let central = at(0x0201_4b50);
        let record = at(0x0606_4b50);
        let locator = at(0x0706_4b50);
        let end = at(0x0605_4b50);
        // APPNOTE 4.3.12: offset 0xFFFFFFFF, then the Zip64 extra field
        // (4.5.3) with the offset after the 5-byte name.
        assert_eq!(field(central + 42, 4), 0xFFFF_FFFF);
        assert_eq!(field(central + 46 + 5, 4), 0x0008_0001);
        assert_eq!(field(central + 46 + 5 + 4, 8), BASE);
        // 4.3.14: one entry, the central directory where it is.
        assert_eq!(field(record + 4, 8), 44);
        assert_eq!(field(record + 32, 8), 1);
        assert_eq!(field(record + 40, 8), (record - central) as u64);
        assert_eq!(field(record + 48, 8), BASE + central as u64);
        // 4.3.15: the record where it is, one disk.
        assert_eq!(locator, record + 56);
        assert_eq!(field(locator + 8, 8), BASE + record as u64);
        assert_eq!(field(locator + 16, 4), 1);
        // 4.3.16: the offset in the Zip64 record, the rest as usual.
        assert_eq!(end, locator + 20);
        assert_eq!(field(end + 10, 2), 1);
        assert_eq!(field(end + 16, 4), 0xFFFF_FFFF);
        assert_eq!(bytes.len(), end + 22);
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
