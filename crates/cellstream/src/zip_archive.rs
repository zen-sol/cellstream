//! The private ZIP writer of xlsx and ods, our own since the `zip` crate
//! cannot take an entry already deflated (#42); reading goes through
//! [`zip_source`](crate::zip_source), also ours (spec §4.6).
//!
//! Streaming to a plain [`Write`], one entry at a time (APPNOTE 6.3.10):
//! every entry but the stored `mimetype` and the encrypted ones is deflated
//! at the level given, every one but `mimetype` has a data descriptor, every
//! timestamp is 1980-01-01 00:00. An entry
//! written a piece at a time never uses Zip64: the caller asks
//! [`ZipArchive::check_room`] before writing, so none reaches 4 GiB
//! uncompressed (spec §9.1). An entry added whole with
//! [`ZipArchive::add_deflated_entry`] or
//! [`ZipArchive::add_encrypted_entry`] uses Zip64 only when its sizes do not
//! fit in 4 bytes (spec §9.3, #523 8.11 R9), and an archive past 4 GiB ends
//! with the Zip64 records (APPNOTE 4.4.1.4).

use std::io::{self, Read, Write};

use crc32fast::Hasher;
use flate2::write::DeflateEncoder;
use flate2::{Compression, CrcReader};

use crate::deflate::DeflateWriter;
use crate::memory::{Charge, MemoryBudget};
use crate::zip_source::{RawEntry, name_bytes};
use crate::{Error, ErrorKind, Location, Result};

/// Bytes of a part buffered before they go to the archive, and of each copy
/// from a temporary file.
pub(crate) const CHUNK: usize = 64 * 1024;

/// The most uncompressed bytes in one entry written a piece at a time: 4 GiB
/// less one byte, since `0xFFFF_FFFF` in a size field means Zip64 (APPNOTE
/// 4.4.8, 4.5.3).
pub(crate) const MAX_ENTRY_LEN: u64 = 0xFFFF_FFFE;

/// A 4-byte field that does not fit: the value is in the Zip64 records
/// (APPNOTE 4.4.1.4).
pub(crate) const FULL_32: u32 = 0xFFFF_FFFF;
/// A 2-byte field that does not fit, as [`FULL_32`].
const FULL_16: u16 = 0xFFFF;
/// The DOS date 1980-01-01 (APPNOTE 4.4.6): day 1, month 1, year 0; the
/// time 00:00 is zero.
const DOS_DATE: u16 = (1 << 5) | 1;
/// Bit 3 of the general purpose flag: a data descriptor follows the data
/// with its CRC and sizes (APPNOTE 4.4.4).
const DATA_DESCRIPTOR: u16 = 1 << 3;
/// The compression methods (APPNOTE 4.4.5).
pub(crate) const STORED: u16 = 0;
pub(crate) const DEFLATED: u16 = 8;
/// The header ID of the Zip64 extended information extra field (APPNOTE
/// 4.5.3).
pub(crate) const ZIP64_EXTRA: u16 = 1;

/// The signatures of the records (APPNOTE 4.3.7, 4.3.9, 4.3.12, 4.3.14 to
/// 4.3.16).
pub(crate) mod signature {
    pub(crate) const LOCAL_HEADER: [u8; 4] = *b"PK\x03\x04";
    pub(crate) const DATA_DESCRIPTOR: [u8; 4] = *b"PK\x07\x08";
    pub(crate) const CENTRAL_HEADER: [u8; 4] = *b"PK\x01\x02";
    pub(crate) const ZIP64_END: [u8; 4] = *b"PK\x06\x06";
    pub(crate) const ZIP64_LOCATOR: [u8; 4] = *b"PK\x06\x07";
    pub(crate) const END: [u8; 4] = *b"PK\x05\x06";
}
/// The versions needed to extract (APPNOTE 4.4.3.2), host MS-DOS (0) in
/// the version made by.
const VERSION_STORED: u16 = 10;
const VERSION_DEFLATED: u16 = 20;
const VERSION_ZIP64: u16 = 45;

/// A ZIP archive written to `W` one entry at a time.
pub(crate) struct ZipArchive<W: Write> {
    sink: Sink<W>,
    level: Compression,
    /// The entries closed, for the central directory: one per part.
    entries: Vec<Record>,
    /// The capacity of `entries` in the Memory Budget, once an entry is
    /// copied; the names count on their own, all kept until the end.
    charge: Charge,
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
    /// Boxed: larger than the sink alone.
    Deflating(Box<DeflateWriter<Counted<W>>>),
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
    compressed: u64,
    len: u64,
    /// The offset of its local header.
    offset: u64,
    /// Whether its sizes are in Zip64 extra fields (APPNOTE 4.5.3).
    zip64: bool,
}

impl Record {
    /// The entry `name` added whole, with a data descriptor: its CRC and
    /// offset are filled by [`ZipArchive::add_whole`].
    fn whole(name: &str, method: u16, [compressed, len]: [u64; 2]) -> Self {
        Self {
            name: name.to_owned(),
            method,
            flags: DATA_DESCRIPTOR,
            crc: 0,
            compressed,
            len,
            offset: 0,
            zip64: false,
        }
    }
}

impl<W: Write> ZipArchive<W> {
    /// As [`with_level`](Self::with_level), for the tests that do not look at
    /// the level.
    #[cfg(test)]
    pub(crate) fn new(sink: W) -> Self {
        Self::with_level(sink, Compression::default())
    }

    /// An empty archive that writes to `sink`, deflated at `level`.
    pub(crate) fn with_level(sink: W, level: Compression) -> Self {
        Self {
            sink: Sink::Plain(Counted {
                inner: sink,
                len: 0,
            }),
            level,
            entries: Vec::new(),
            charge: Charge::default(),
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
        let header = local_header(name.as_bytes(), DEFLATED, DATA_DESCRIPTOR, 0, [0; 2], false);
        self.write_plain(name, &[&header])?;
        self.data_start = offset + header.len() as u64;
        let Sink::Plain(out) = std::mem::replace(&mut self.sink, Sink::Broken) else {
            unreachable!("`plain` proved the sink plain");
        };
        self.sink = Sink::Deflating(Box::new(DeflateWriter::new(out, self.level)));
        self.entry = Some(Record {
            name: name.to_owned(),
            method: DEFLATED,
            flags: DATA_DESCRIPTOR,
            crc: 0,
            compressed: 0,
            len: 0,
            offset,
            zip64: false,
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
        let header = local_header(name.as_bytes(), STORED, 0, crc, [len; 2], false);
        self.write_plain(name, &[&header, bytes])?;
        self.entries.push(Record {
            name: name.to_owned(),
            method: STORED,
            flags: 0,
            crc,
            compressed: len.into(),
            len: len.into(),
            offset,
            zip64: false,
        });
        Ok(())
    }

    /// Closes the open entry, if any, and adds the entry `name` holding
    /// `head` and then the `rest_len` bytes that `rest` holds compressed in
    /// `rest_deflated_len` bytes, a [`Deflated`] stream already finished
    /// with CRC `rest_crc`.
    ///
    /// `head` ends with a sync flush, an empty stored block that is not the
    /// last (RFC 1951 3.2.3, 3.2.4), so the stream of `rest` follows on a
    /// byte boundary; it starts from an empty window, so it never refers
    /// back to `head`. Nothing is compressed twice (#42).
    ///
    /// The entry uses Zip64 only when a size does not fit in 4 bytes, in the
    /// one form that both Excel and LibreOffice read (#523 8.11 R9): sizes 0
    /// in the local header, its Zip64 extra field with zeros, the sizes in
    /// 8 bytes in the data descriptor (APPNOTE 4.3.9.2) and in the extra
    /// field of the central directory. Excel refuses the same entry with
    /// `0xFFFF_FFFF` as the local sizes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] as [`start_entry`](Self::start_entry), if reading
    /// `rest` fails, or if `rest` does not hold `rest_deflated_len` bytes.
    pub(crate) fn add_deflated_entry(
        &mut self,
        name: &str,
        head: &[u8],
        rest: impl Read,
        rest_crc: &Hasher,
        rest_len: u64,
        rest_deflated_len: u64,
    ) -> Result<()> {
        self.start(name)?;
        let len = head.len() as u64 + rest_len;
        let mut crc = Hasher::new();
        crc.update(head);
        crc.combine(rest_crc);
        let deflated_head = deflated_head(name, head, self.level)?;
        let compressed = deflated_head.len() as u64 + rest_deflated_len;
        let bytes = deflated_head.chain(rest);
        let entry = Record::whole(name, DEFLATED, [compressed, len]);
        self.add_whole(entry, bytes, |_| crc.finalize())
    }

    /// Closes the open entry, if any, and adds the entry `name` holding the
    /// `len` bytes of `bytes`, which are encrypted: STORED, as ODF 1.4 Part 2
    /// §3.4.1 says, and with a data descriptor, as `LibreOffice` writes it.
    /// It uses Zip64 as [`add_deflated_entry`](Self::add_deflated_entry).
    ///
    /// # Errors
    ///
    /// As [`add_deflated_entry`](Self::add_deflated_entry).
    pub(crate) fn add_encrypted_entry(
        &mut self,
        name: &str,
        bytes: impl Read,
        len: u64,
    ) -> Result<()> {
        self.start(name)?;
        let bytes = CrcReader::new(bytes);
        let entry = Record::whole(name, STORED, [len, len]);
        self.add_whole(entry, bytes, |read| read.crc().sum())
    }

    /// Closes the open entry, if any, and adds `raw`, an entry of another
    /// archive, with the same name, method, CRC, sizes and compressed bytes
    /// (spec §9.6). Without a data descriptor, unless it needs Zip64: the
    /// stored `mimetype` of an ods must have none.
    ///
    /// Its name may already be there: two entries of the source with one
    /// name are both copied. A received file can have any number of entries,
    /// so what the central directory keeps of them counts in `budget`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the entry does not fit in the
    /// central directory, [`ErrorKind::Io`] if writing fails, or the error
    /// of the source.
    pub(crate) fn add_raw_entry(
        &mut self,
        raw: RawEntry<impl Read>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        self.close_entry()?;
        budget.reserve(raw.name.len())?;
        self.charge.reserve(&mut self.entries, 1, budget)?;
        let entry = Record {
            flags: raw.flags,
            crc: raw.crc,
            ..Record::whole(&raw.name, raw.method, [raw.compressed, raw.len])
        };
        self.add_whole(entry, raw.data, |_| raw.crc)
    }

    /// Closes the open entry, if any, and adds `entry`, whose compressed
    /// bytes are `bytes`; `crc` gives the CRC-32 once they are read. With
    /// [`DATA_DESCRIPTOR`] in its flags, or in Zip64, the CRC and the sizes
    /// follow the data; else `entry` has them and the local header too.
    fn add_whole<R: Read>(
        &mut self,
        mut entry: Record,
        mut bytes: R,
        crc: impl FnOnce(R) -> u32,
    ) -> Result<()> {
        entry.zip64 = fit_32(entry.len).is_none() || fit_32(entry.compressed).is_none();
        if entry.zip64 {
            entry.flags |= DATA_DESCRIPTOR;
        }
        let described = entry.flags & DATA_DESCRIPTOR != 0;
        entry.offset = self.next_offset(&entry.name)?;
        let (header_crc, sizes) = if described {
            (0, [0; 2])
        } else {
            let sizes = [field_32(entry.compressed), field_32(entry.len)];
            (entry.crc, sizes)
        };
        let name = entry.name.as_str();
        let header = local_header(
            &name_bytes(name, entry.flags),
            entry.method,
            entry.flags,
            header_crc,
            sizes,
            entry.zip64,
        );
        let out = self.plain(name)?;
        let data_start = out.len + header.len() as u64;
        let copied = out
            .write_all(&header)
            .and_then(|()| io::copy(&mut bytes, out));
        if let Err(source) = copied {
            self.sink = Sink::Broken;
            // The error of the source of a copied entry, if it is one.
            return Err(Error::carried_by(&source).unwrap_or_else(|| write_error(name, source)));
        }
        if out.len - data_start != entry.compressed {
            self.sink = Sink::Broken;
            return Err(unusable(name, "the part is not as long as said"));
        }
        entry.crc = crc(bytes);
        if described {
            self.write_plain(&entry.name, &[&data_descriptor(&entry)])?;
        }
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
            tail.extend(signature::ZIP64_END);
            tail.extend(44_u64.to_le_bytes());
            tail.extend(VERSION_ZIP64.to_le_bytes());
            tail.extend(VERSION_ZIP64.to_le_bytes());
            tail.extend([0; 8]);
            tail.extend((count as u64).to_le_bytes());
            tail.extend((count as u64).to_le_bytes());
            tail.extend(size.to_le_bytes());
            tail.extend(start.to_le_bytes());
            tail.extend(signature::ZIP64_LOCATOR);
            tail.extend(0_u32.to_le_bytes());
            tail.extend(end.to_le_bytes());
            tail.extend(1_u32.to_le_bytes());
        }
        // APPNOTE 4.3.16 End of central directory record.
        let count_16 = count_16.unwrap_or(FULL_16);
        tail.extend(signature::END);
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
        // Linear, but only for the parts we write: a copied entry does not
        // pass here.
        if self.entries.iter().any(|entry| entry.name == name) {
            return Err(unusable(name, "the part is already in the archive"));
        }
        self.next_offset(name)
    }

    /// Where the local header of the next entry, `name`, goes.
    fn next_offset(&mut self, name: &str) -> Result<u64> {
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

    /// Writes `parts` to the sink between entries. After a failure the
    /// archive is unusable: what follows would start in the middle of them.
    fn write_plain(&mut self, name: &str, parts: &[&[u8]]) -> Result<()> {
        let out = self.plain(name)?;
        if let Err(source) = parts.iter().try_for_each(|part| out.write_all(part)) {
            self.sink = Sink::Broken;
            return Err(write_error(name, source));
        }
        Ok(())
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
        entry.compressed = out.len - self.data_start;
        entry.len = self.entry_len;
        if fit_32(entry.compressed).is_none() || fit_32(entry.len).is_none() {
            return Err(too_big(name));
        }
        entry.crc = self.crc.clone().finalize();
        out.write_all(&data_descriptor(&entry))
            .map_err(|e| write_error(name, e))?;
        self.sink = Sink::Plain(out);
        self.entries.push(entry);
        Ok(())
    }
}

/// `head`, the start of the part `name`, deflated at `level` up to a sync
/// flush, for the stream that follows in
/// [`ZipArchive::add_deflated_entry`].
///
/// # Errors
///
/// [`ErrorKind::Io`] if it does not compress.
pub(crate) fn deflated_head(name: &str, head: &[u8], level: Compression) -> Result<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), level);
    // `flush` is a sync flush in `flate2`.
    encoder
        .write_all(head)
        .and_then(|()| encoder.flush())
        .map_err(|e| write_error(name, e))?;
    Ok(std::mem::take(encoder.get_mut()))
}

/// A raw deflate stream (RFC 1951) with the CRC-32 of what it holds: an entry compressed ahead of
/// [`ZipArchive::add_deflated_entry`], the body of the ods `content.xml`.
pub(crate) struct Deflated<W: Write> {
    encoder: DeflateWriter<W>,
    crc: Hasher,
}

impl<W: Write> Deflated<W> {
    /// An empty stream that writes to `sink`, deflated at `level`.
    pub(crate) fn new(sink: W, level: Compression) -> Self {
        Self {
            encoder: DeflateWriter::new(sink, level),
            crc: Hasher::new(),
        }
    }

    /// Compresses `bytes` into the stream.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.encoder.write_all(bytes)?;
        self.crc.update(bytes);
        Ok(())
    }

    /// The sink, to take what it holds.
    pub(crate) fn sink(&mut self) -> &mut W {
        self.encoder.sink()
    }

    /// Ends the stream with its last block and returns the sink and the CRC.
    pub(crate) fn finish(self) -> io::Result<(W, Hasher)> {
        Ok((self.encoder.finish()?, self.crc))
    }
}

/// APPNOTE 4.3.9 Data descriptor, with its signature (4.3.9.4), and its
/// sizes in 8 bytes for a Zip64 entry (4.3.9.2).
fn data_descriptor(entry: &Record) -> Vec<u8> {
    let mut descriptor = Vec::with_capacity(24);
    descriptor.extend(signature::DATA_DESCRIPTOR);
    descriptor.extend(entry.crc.to_le_bytes());
    if entry.zip64 {
        descriptor.extend(entry.compressed.to_le_bytes());
        descriptor.extend(entry.len.to_le_bytes());
    } else {
        descriptor.extend(field_32(entry.compressed).to_le_bytes());
        descriptor.extend(field_32(entry.len).to_le_bytes());
    }
    descriptor
}

/// APPNOTE 4.3.7 Local file header: without extra field, or for a Zip64
/// entry with the Zip64 extra field (4.5.3) holding zeros, as the sizes.
fn local_header(
    name: &[u8],
    method: u16,
    flags: u16,
    crc: u32,
    [compressed, len]: [u32; 2],
    zip64: bool,
) -> Vec<u8> {
    let version = match method {
        _ if zip64 => VERSION_ZIP64,
        STORED => VERSION_STORED,
        _ => VERSION_DEFLATED,
    };
    let extra = zip64_extra(if zip64 { &[0; 16] } else { &[] });
    let mut header = Vec::with_capacity(30 + name.len() + extra.len());
    header.extend(signature::LOCAL_HEADER);
    header.extend(version.to_le_bytes());
    header.extend(flags.to_le_bytes());
    header.extend(method.to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(DOS_DATE.to_le_bytes());
    header.extend(crc.to_le_bytes());
    header.extend(compressed.to_le_bytes());
    header.extend(len.to_le_bytes());
    header.extend(name_len(name).to_le_bytes());
    header.extend(extra_len(&extra).to_le_bytes());
    header.extend(name);
    header.extend(extra);
    header
}

/// The Zip64 extended information extra field (APPNOTE 4.5.3) holding
/// `data`, or nothing for no data.
fn zip64_extra(data: &[u8]) -> Vec<u8> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut extra = Vec::with_capacity(4 + data.len());
    extra.extend(ZIP64_EXTRA.to_le_bytes());
    extra.extend(extra_len(data).to_le_bytes());
    extra.extend(data);
    extra
}

/// The length of an extra field or its data, at most 28 bytes here.
fn extra_len(extra: &[u8]) -> u16 {
    u16::try_from(extra.len()).unwrap_or(u16::MAX)
}

/// APPNOTE 4.3.12 Central directory header, with the Zip64 extra field
/// (4.5.3) holding, in this order, the sizes of a Zip64 entry and the offset
/// when it does not fit in 4 bytes.
fn central_header(entry: &Record) -> Vec<u8> {
    let offset = fit_32(entry.offset);
    let mut data = Vec::new();
    if entry.zip64 {
        data.extend(entry.len.to_le_bytes());
        data.extend(entry.compressed.to_le_bytes());
    }
    if offset.is_none() {
        data.extend(entry.offset.to_le_bytes());
    }
    let extra = zip64_extra(&data);
    let (compressed, len) = if entry.zip64 {
        (FULL_32, FULL_32)
    } else {
        (field_32(entry.compressed), field_32(entry.len))
    };
    let version = match entry.method {
        _ if !extra.is_empty() => VERSION_ZIP64,
        STORED => VERSION_STORED,
        _ => VERSION_DEFLATED,
    };
    let name = name_bytes(&entry.name, entry.flags);
    let mut header = Vec::with_capacity(46 + name.len() + extra.len());
    header.extend(signature::CENTRAL_HEADER);
    header.extend(version.to_le_bytes());
    header.extend(version.to_le_bytes());
    header.extend(entry.flags.to_le_bytes());
    header.extend(entry.method.to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(DOS_DATE.to_le_bytes());
    header.extend(entry.crc.to_le_bytes());
    header.extend(compressed.to_le_bytes());
    header.extend(len.to_le_bytes());
    header.extend(name_len(&name).to_le_bytes());
    header.extend(extra_len(&extra).to_le_bytes());
    // Comment length, disk number start, internal and external attributes.
    header.extend([0; 2 + 2 + 2 + 4]);
    header.extend(offset.unwrap_or(FULL_32).to_le_bytes());
    header.extend(&*name);
    header.extend(extra);
    header
}

/// The length of a part name, checked in [`ZipArchive::start`].
fn name_len(name: &[u8]) -> u16 {
    u16::try_from(name.len()).unwrap_or(u16::MAX)
}

/// `n` as a 4-byte field, unless it needs Zip64 (APPNOTE 4.4.1.4).
fn fit_32(n: u64) -> Option<u32> {
    u32::try_from(n).ok().filter(|&n| n != FULL_32)
}

/// `n` as a 4-byte field, `0xFFFF_FFFF` if it needs Zip64.
fn field_32(n: u64) -> u32 {
    fit_32(n).unwrap_or(FULL_32)
}

/// The [`Location`] of the part `name`, or none for an empty name.
pub(crate) fn part(name: &str) -> Location {
    if name.is_empty() {
        Location::default()
    } else {
        Location::in_part(name)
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
    use crate::zip_source::ZipSource;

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

    // APPNOTE 4.3.6: the entries in the order they are written (spec §9.1).
    #[test]
    fn entries_read_back_in_order() {
        let big = vec![b'a'; 100_000];
        let bytes = archive(&[("xl/b.xml", b"<b/>"), ("a.xml", &big)]);
        let entries = read_back(bytes);
        assert_eq!(entries[0], ("xl/b.xml".to_owned(), b"<b/>".to_vec()));
        assert_eq!(entries[1], ("a.xml".to_owned(), big));
        assert_eq!(entries.len(), 2);
    }

    // APPNOTE 4.4.5: method 8, deflate; 4.4.6: the DOS date 1980-01-01 00:00.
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

    // ODF 1.4 Part 2 §3.3: `mimetype` first, not compressed, no extra field.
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

    // Spec §9.3: `content.xml` is its head, then the body already deflated in
    // the temporary file.
    #[test]
    fn deflated_entry_is_its_head_then_the_rest() {
        let text: Vec<u8> = (0..200_000_u32).flat_map(u32::to_le_bytes).collect();
        let mut rest = Deflated::new(Vec::new(), Compression::default());
        rest.write(&text).unwrap();
        rest.write(b"</a>").unwrap();
        let (deflated, crc) = rest.finish().unwrap();
        let mut zip = ZipArchive::new(Vec::new());
        zip.add_stored_entry("mimetype", b"m").unwrap();
        let deflated_len = deflated.len() as u64;
        zip.add_deflated_entry(
            "a.xml",
            b"<a>",
            &deflated[..],
            &crc,
            text.len() as u64 + 4,
            deflated_len,
        )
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

    /// An empty deflate stream and its CRC.
    fn empty_stream() -> (Vec<u8>, Hasher) {
        Deflated::new(Vec::new(), Compression::default())
            .finish()
            .unwrap()
    }

    /// The bytes of an archive with only `content.xml`, as if `rest_len`
    /// bytes were in an empty stream: the sizes are what is checked.
    fn deflated_only(head: &[u8], rest_len: u64) -> Vec<u8> {
        let (deflated, crc) = empty_stream();
        let mut zip = ZipArchive::new(Vec::new());
        let deflated_len = deflated.len() as u64;
        zip.add_deflated_entry(
            "content.xml",
            head,
            &deflated[..],
            &crc,
            rest_len,
            deflated_len,
        )
        .unwrap();
        zip.finish().unwrap()
    }

    // APPNOTE 4.4.1.4: Zip64 only for a size that does not fit (spec §9.3).
    #[test]
    fn deflated_entry_below_4_gib_has_no_zip64() {
        let bytes = deflated_only(b"", MAX_ENTRY_LEN);
        // APPNOTE 4.3.7: version 20, no extra field.
        assert_eq!(&bytes[4..6], [20, 0]);
        assert_eq!(&bytes[28..30], [0, 0]);
        assert!(!bytes.windows(4).any(|w| w == [1, 0, 16, 0]));
    }

    // APPNOTE 4.4.1.4, 4.5.3 (spec §9.3); #523 8.11 R9: the form that Excel
    // and LibreOffice both read.
    #[test]
    fn deflated_entry_of_4_gib_is_zip64() {
        let len = MAX_ENTRY_LEN + 1;
        let bytes = deflated_only(b"<", MAX_ENTRY_LEN);
        let field = |at: usize, n: usize| {
            let mut buf = [0; 8];
            buf[..n].copy_from_slice(&bytes[at..at + n]);
            u64::from_le_bytes(buf)
        };
        // APPNOTE 4.3.7: version 45, data descriptor, sizes 0, then the
        // 11-byte name and the Zip64 extra field (4.5.3) with zeros.
        assert_eq!(field(4, 2), 45);
        assert_eq!(field(6, 2), 8);
        assert_eq!(field(18, 8), 0);
        assert_eq!(field(28, 2), 20);
        assert_eq!(field(30 + 11, 4), 0x0010_0001);
        assert_eq!((field(30 + 11 + 4, 8), field(30 + 11 + 12, 8)), (0, 0));
        // 4.3.9.2: the data descriptor with 8-byte sizes.
        let descriptor = bytes
            .windows(4)
            .position(|w| w == 0x0807_4b50_u32.to_le_bytes())
            .unwrap();
        let compressed = field(descriptor + 8, 8);
        assert_eq!(compressed, (descriptor - (30 + 11 + 20)) as u64);
        assert_eq!(field(descriptor + 16, 8), len);
        // 4.3.12: sizes 0xFFFFFFFF, both in the extra field, uncompressed
        // first; the offset fits.
        let central = descriptor + 24;
        assert_eq!(field(central, 4), 0x0201_4b50);
        assert_eq!(field(central + 4, 4), 0x002d_002d);
        assert_eq!(field(central + 20, 8), u64::MAX);
        assert_eq!(field(central + 30, 2), 20);
        assert_eq!(field(central + 42, 4), 0);
        assert_eq!(field(central + 46 + 11, 4), 0x0010_0001);
        assert_eq!(field(central + 46 + 11 + 4, 8), len);
        assert_eq!(field(central + 46 + 11 + 12, 8), compressed);
        assert_eq!(field(central + 46 + 11 + 20, 4), 0x0605_4b50);
    }

    // APPNOTE 4.4.8: the compressed size is the bytes that follow the header;
    // a stream shorter than that would make the archive unreadable.
    #[test]
    fn deflated_entry_shorter_than_said_is_io() {
        let (deflated, crc) = empty_stream();
        let mut zip = ZipArchive::new(Vec::new());
        let error = zip
            .add_deflated_entry("content.xml", b"", &deflated[..], &crc, 0, 100)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
    }

    // APPNOTE 4.4.1.4: past 4 GiB the archive ends with the Zip64 records
    // (spec §9.1).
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

    // Spec §12: two writes, the same bytes.
    #[test]
    fn same_input_same_bytes() {
        let entries: &[(&str, &[u8])] = &[("a.xml", b"<a/>"), ("b.xml", b"<b>text</b>")];
        assert_eq!(archive(entries), archive(entries));
    }

    // APPNOTE 4.4.8, 4.4.9: an entry may have no data.
    #[test]
    fn empty_entry_reads_back_empty() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("empty.xml").unwrap();
        let entries = read_back(zip.finish().unwrap());
        assert_eq!(entries, [("empty.xml".to_owned(), Vec::new())]);
    }

    // ECMA-376 Part 2 §6.2.2.1: a part name identifies one part.
    #[test]
    fn duplicate_name_is_io() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("a.xml").unwrap();
        assert_eq!(zip.start_entry("a.xml").unwrap_err().kind(), ErrorKind::Io);
    }

    // APPNOTE 4.3.6: file data always follows a local file header.
    #[test]
    fn write_without_entry_is_io() {
        let mut zip = ZipArchive::new(Vec::new());
        assert_eq!(zip.write(b"x").unwrap_err().kind(), ErrorKind::Io);
    }

    /// A sink whose first write fails, then takes everything.
    struct FailsOnce(Vec<u8>, bool);

    impl Write for FailsOnce {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.1, true) {
                self.0.extend(buf);
                Ok(buf.len())
            } else {
                Err(io::Error::other("disk full"))
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // APPNOTE 4.3.6: an archive is its entries back to back; after a local
    // header or a stored entry written half way, a next entry would start
    // in the middle of it, so the archive refuses to go on.
    #[test]
    fn a_failed_write_between_entries_breaks_the_archive() {
        let mut zip = ZipArchive::new(FailsOnce(Vec::new(), false));
        assert_eq!(zip.start_entry("a.xml").unwrap_err().kind(), ErrorKind::Io);
        assert_eq!(zip.start_entry("b.xml").unwrap_err().kind(), ErrorKind::Io);
        let mut zip = ZipArchive::new(FailsOnce(Vec::new(), false));
        let error = zip.add_stored_entry("mimetype", b"x").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        let error = zip.add_stored_entry("b.xml", b"y").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert_eq!(error.location().part(), Some("b.xml"));
    }

    // Spec §9.1: every part below 4 GiB; APPNOTE 4.4.1.4: 0xFFFFFFFF would
    // mean Zip64.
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

    /// `bytes` with every entry copied as it is.
    fn copy(bytes: Vec<u8>) -> Result<Vec<u8>> {
        let mut budget = crate::memory::budget();
        let mut source = ZipSource::new(Cursor::new(bytes), &mut budget)?;
        let mut copy = ZipArchive::new(Vec::new());
        for index in 0..source.names().count() {
            copy.add_raw_entry(source.raw_entry(index)?, &mut budget)?;
        }
        copy.finish()
    }

    /// The offset of the first central directory header.
    fn central(bytes: &[u8]) -> usize {
        bytes
            .windows(4)
            .position(|w| w == signature::CENTRAL_HEADER)
            .unwrap()
    }

    // Spec §9.6: what is not changed stays identical. APPNOTE 4.4: the same
    // name, method, CRC, sizes and compressed bytes, in the same order.
    #[test]
    fn a_copied_entry_keeps_its_compressed_bytes() {
        let text = b"<row/>".repeat(5_000);
        let mut source = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, method) in [
            ("xl/a.xml", CompressionMethod::Deflated),
            ("xl/media/é.png", CompressionMethod::Stored),
        ] {
            let options = zip::write::SimpleFileOptions::DEFAULT.compression_method(method);
            source.start_file(name, options).unwrap();
            source.write_all(&text).unwrap();
        }
        let source = source.finish().unwrap().into_inner();
        let raw = |bytes: &[u8]| -> Vec<_> {
            let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
            (0..zip.len())
                .map(|i| {
                    let mut entry = zip.by_index_raw(i).unwrap();
                    let mut data = Vec::new();
                    entry.read_to_end(&mut data).unwrap();
                    let name = entry.name_raw().to_vec();
                    (name, entry.compression(), entry.crc32(), entry.size(), data)
                })
                .collect()
        };
        let copied = copy(source.clone()).unwrap();
        assert_eq!(raw(&copied), raw(&source));
        assert_eq!(read_back(copied.clone())[1].1, text);
        // APPNOTE 4.3.7: CRC and sizes in the local header, no data
        // descriptor, as the stored `mimetype` of an ods must be.
        assert_eq!(&copied[6..8], [0, 0]);
        assert_eq!(&copied[14..18], crc32fast::hash(&text).to_le_bytes());
    }

    // Spec §9.6: a part that is not changed is not decompressed, so a broken
    // one and one of a method the Reader does not read stay as they were.
    #[test]
    fn a_copied_entry_is_not_decompressed() {
        let mut source = archive(&[("a.bin", b"abc")]);
        let at = central(&source);
        // APPNOTE 4.3.12: method 12 (BZIP2), a wrong CRC.
        source[at + 10..at + 12].copy_from_slice(&12_u16.to_le_bytes());
        source[at + 16..at + 20].copy_from_slice(&0xDEAD_BEEF_u32.to_le_bytes());
        let copied = copy(source.clone()).unwrap();
        let to = central(&copied);
        // Method, time, date, CRC and sizes.
        assert_eq!(&copied[to + 10..to + 28], &source[at + 10..at + 28]);
    }

    // APPNOTE 4.4.4, appendix D: a name without bit 11 is in IBM code page
    // 437, where 0x82 is `é`; the bytes and the flags stay.
    #[test]
    fn a_copied_entry_keeps_the_bytes_of_its_name() {
        let mut source = archive(&[("a.xml", b"<a/>")]);
        let at = central(&source);
        source[at + 46] = 0x82;
        let copied = copy(source).unwrap();
        let to = central(&copied);
        assert_eq!(&copied[to + 46..to + 51], b"\x82.xml");
        assert_eq!(&copied[30..35], b"\x82.xml");
        assert_eq!(&copied[to + 8..to + 10], [0, 0]);
    }

    // Spec §9.6: two entries with one name stay two, while a part we write
    // cannot take the name of one that is there.
    #[test]
    fn copied_entries_can_share_a_name() {
        let mut source = archive(&[("a.xml", b"<a/>"), ("b.xml", b"<b/>")]);
        let at = central(&source);
        let second = at + 46 + 5;
        assert_eq!(&source[second + 46..second + 51], b"b.xml");
        source[second + 46] = b'a';
        let copied = copy(source).unwrap();
        let to = central(&copied);
        assert_eq!(&copied[to + 46..to + 51], b"a.xml");
        assert_eq!(&copied[to + 51 + 46..to + 51 + 51], b"a.xml");

        let mut budget = crate::memory::budget();
        let mut source = ZipSource::new(Cursor::new(copied), &mut budget).unwrap();
        let mut copy = ZipArchive::new(Vec::new());
        copy.add_raw_entry(source.raw_entry(0).unwrap(), &mut budget)
            .unwrap();
        assert_eq!(copy.start_entry("a.xml").unwrap_err().kind(), ErrorKind::Io);
    }

    // APPNOTE 4.4.8: an entry that would end past the file is broken.
    #[test]
    fn a_copied_entry_past_the_end_is_corrupt() {
        let mut source = archive(&[("a.xml", b"<a/>")]);
        let at = central(&source);
        source[at + 20..at + 24].copy_from_slice(&1_000_u32.to_le_bytes());
        let error = copy(source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("a.xml"));
    }

    // APPNOTE 4.4.1.4; #523 8.11 R9: a copied entry of 4 GiB takes the form
    // of `deflated_entry_of_4_gib_is_zip64`.
    #[test]
    fn a_copied_entry_of_4_gib_is_zip64() {
        let mut zip = ZipArchive::new(Vec::new());
        let raw = RawEntry {
            name: "a.xml".to_owned(),
            method: DEFLATED,
            flags: 0,
            crc: 7,
            compressed: 2,
            len: MAX_ENTRY_LEN + 1,
            data: &[3, 0][..],
        };
        zip.add_raw_entry(raw, &mut crate::memory::budget())
            .unwrap();
        let bytes = zip.finish().unwrap();
        // Version 45, data descriptor, CRC and sizes 0.
        assert_eq!(&bytes[4..8], [45, 0, 8, 0]);
        assert_eq!(&bytes[14..26], [0; 12]);
        // 4.3.9.2: after the 30 bytes, the name, the extra field and the data.
        let descriptor = 30 + 5 + 20 + 2;
        assert_eq!(&bytes[descriptor + 4..descriptor + 8], 7_u32.to_le_bytes());
    }

    // Spec §9.1: the 4 GiB limit is per part, not per archive.
    #[test]
    fn a_new_entry_starts_from_zero() {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("a.xml").unwrap();
        zip.entry_len = MAX_ENTRY_LEN;
        zip.start_entry("b.xml").unwrap();
        zip.check_room(1).unwrap();
    }
}
