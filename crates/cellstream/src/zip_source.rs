//! The private ZIP reader of xlsx and ods (spec §9.1): with
//! [`zip_archive`](crate::zip_archive) for writing, the only module that
//! knows the ZIP format.
//!
//! The central directory stays in RAM, counted in the Memory Budget (spec
//! §10.1): each entry is our own reader over the shared source, so a Sheet
//! and the Shared Strings Table can be read at the same time.

use std::borrow::Cow;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};

use flate2::Crc;
use flate2::read::DeflateDecoder;

use crate::le::{u16_at, u32_at, u64_at};
use crate::memory::{Charge, MemoryBudget};
use crate::temp::TempFile;
use crate::zip_archive::{DEFLATED, FULL_32, STORED, ZIP64_EXTRA, part, signature};
use crate::zip_cipher::{Deciphered, EntryCipher};
use crate::{Error, ErrorKind, Result};

/// A ZIP archive open for reading: the central directory in RAM, the entries
/// read on demand (spec §9.1).
pub(crate) struct ZipSource<R> {
    entries: Vec<CentralEntry>,
    /// What `entries` holds in the Memory Budget.
    charge: Charge,
    source: SharedSource<R>,
    /// The entries encrypted by themselves, by [`part_key`], with how they
    /// decrypt and their size in clear: the parts of an ods, a few.
    encrypted: Vec<(Vec<u8>, EntryCipher, u64)>,
    /// The parts that [`Self::replace_all`] gave, by [`part_key`], each where
    /// it starts in its file, with their size.
    replaced: Vec<(Vec<u8>, SharedSource<TempFile>, u64)>,
}

/// An entry of the central directory (APPNOTE 4.3.12).
struct CentralEntry {
    name: String,
    /// The general purpose bit flags (4.4.4).
    flags: u16,
    /// The compression method (4.4.5).
    method: u16,
    crc: u32,
    compressed_size: u64,
    size: u64,
    /// Where the local header starts in the source, with the shift of the
    /// data before the archive.
    local_header: u64,
}

impl<R: Read + Seek> ZipSource<R> {
    /// Reads the central directory of the archive in `source`, accounted in
    /// `budget` until [`Self::release`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a ZIP that cannot be read,
    /// [`ErrorKind::MemoryBudgetExceeded`] if the central directory does not
    /// fit, [`ErrorKind::Io`] if reading fails.
    pub(crate) fn new(source: R, budget: &mut MemoryBudget) -> Result<Self> {
        let mut source = SharedSource {
            inner: Arc::new(Mutex::new(source)),
            position: 0,
        };
        let mut first_error = None;
        // At most one per candidate, of fixed size: outside the budget.
        let mut tried = Vec::new();
        for at in end_candidates(&mut source)? {
            let read = read_end(&mut source, at).and_then(|end| {
                let start = central_start(&mut source, &end)?;
                if tried.contains(&(start, end.size)) {
                    return Ok(None);
                }
                tried.push((start, end.size));
                read_central(&mut source, start, &end, budget).map(Some)
            });
            match read {
                Ok(Some((entries, charge))) => {
                    return Ok(Self {
                        entries,
                        charge,
                        source,
                        encrypted: Vec::new(),
                        replaced: Vec::new(),
                    });
                }
                Ok(None) => {}
                Err(error) if error.kind() == ErrorKind::Corrupt => {
                    first_error.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(first_error.unwrap_or_else(|| broken_end("it is missing")))
    }

    /// Gives back what the central directory holds in `budget`.
    pub(crate) fn release(mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
    }

    /// The names of the entries, as the central directory has them.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.name.as_str())
    }

    /// The name at `index` of [`Self::names`].
    pub(crate) fn name(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(|entry| entry.name.as_str())
    }

    /// Whether the archive has an entry for the part `name`, matched as in
    /// [`part_key`].
    pub(crate) fn has(&self, name: &str) -> bool {
        let key = part_key(name);
        self.entries
            .iter()
            .any(|entry| part_key(&entry.name) == key)
    }

    /// Makes [`Self::entry`] give the part `name` in clear: decrypted with
    /// `cipher`, then inflated to `size` bytes (ODF 1.4 Part 2 §3.4).
    pub(crate) fn decrypt(&mut self, name: &str, cipher: EntryCipher, size: u64) {
        self.encrypted.push((part_key(name), cipher, size));
    }

    /// Whether [`Self::decrypt`] was given the part `name`.
    pub(crate) fn is_decrypted(&self, name: &str) -> bool {
        let key = part_key(name);
        self.encrypted.iter().any(|(part, ..)| *part == key)
    }

    /// Makes [`Self::entry`] give the `size` bytes of `file` for the part
    /// `name`, also one that the archive does not have; the last one given
    /// counts.
    pub(crate) fn replace(&mut self, name: &str, file: TempFile, size: u64) {
        self.replace_all(file, &[(name.to_owned(), size)]);
    }

    /// [`Self::replace`] for `parts`, each a name and a size, which are in
    /// `file` one after the other.
    pub(crate) fn replace_all(&mut self, file: TempFile, parts: &[(String, u64)]) {
        let mut file = SharedSource {
            inner: Arc::new(Mutex::new(file)),
            position: 0,
        };
        for (name, size) in parts {
            self.replaced.push((part_key(name), file.clone(), *size));
            file.position += size;
        }
    }

    /// Whether [`Self::replace`] was given the part `name`.
    pub(crate) fn is_replaced(&self, name: &str) -> bool {
        let key = part_key(name);
        self.replaced.iter().any(|(part, ..)| *part == key)
    }

    /// The entry at `index` of [`Self::names`] as the archive stores it, to
    /// copy it without decompressing it: an encrypted or broken one included.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the entry cannot be found or ends past the
    /// file, [`ErrorKind::Io`] if reading fails.
    ///
    /// # Panics
    ///
    /// If `index` is not below the number of entries.
    pub(crate) fn raw_entry(&mut self, index: usize) -> Result<RawEntry<impl Read + use<R>>> {
        #[expect(clippy::indexing_slicing, reason = "documented under Panics")]
        let entry = &self.entries[index];
        let data = data(&mut self.source, entry, &entry.name)?;
        let len = self.source.seek(SeekFrom::End(0)).map_err(read_error)?;
        let end = data.get_ref().position.checked_add(entry.compressed_size);
        if end.is_none_or(|end| end > len) {
            return Err(corrupt(&entry.name, "it ends past the end of the file"));
        }
        Ok(RawEntry {
            name: entry.name.clone(),
            method: entry.method,
            flags: entry.flags & (METHOD_FLAGS | UTF8_NAME),
            crc: entry.crc,
            compressed: entry.compressed_size,
            len: entry.size,
            data,
        })
    }

    /// The entry of the part `name`, or none if the archive has no such
    /// entry. Names match as in [`part_key`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if two entries match or the entry cannot be
    /// read, [`ErrorKind::Io`] if reading fails.
    pub(crate) fn entry(&mut self, name: &str) -> Result<Option<ZipEntry<R>>> {
        let key = part_key(name);
        let mut replaced = self.replaced.iter().rev();
        if let Some((_, file, size)) = replaced.find(|(part, ..)| *part == key) {
            return Ok(Some(ZipEntry {
                body: Body::Replaced(file.clone().take(*size)),
                name: name.to_owned(),
                crc: Crc::new(),
                len: 0,
                expected_crc: None,
                expected_len: *size,
            }));
        }
        let mut matching = self
            .entries
            .iter()
            .filter(|entry| part_key(&entry.name) == key);
        let Some(entry) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() {
            return Err(corrupt(name, "two entries have the name of the part"));
        }
        // APPNOTE 4.4.4: bit 0 of the general purpose flags.
        if entry.flags & 1 != 0 {
            return Err(
                Error::new(ErrorKind::Encrypted, "the ZIP entry is encrypted")
                    .with_location(part(name)),
            );
        }
        let window = data(&mut self.source, entry, name)?;
        let body = match entry.method {
            STORED => Body::Stored(window),
            DEFLATED => Body::Deflated(DeflateDecoder::new(window)),
            other => {
                return Err(corrupt(
                    name,
                    &format!(
                        "the compression method {other} is neither stored (0) nor deflate (8)"
                    ),
                ));
            }
        };
        let entry = ZipEntry {
            body,
            name: name.to_owned(),
            crc: Crc::new(),
            len: 0,
            expected_crc: Some(entry.crc),
            expected_len: entry.size,
        };
        let encrypted = self.encrypted.iter().find(|(part, ..)| *part == key);
        let Some((_, cipher, size)) = encrypted else {
            return Ok(Some(entry));
        };
        let len = entry.expected_len;
        let clear =
            Deciphered::new(entry, len, cipher).map_err(|error| entry_error(name, &error))?;
        Ok(Some(ZipEntry {
            body: Body::Encrypted(Box::new(DeflateDecoder::new(clear))),
            name: name.to_owned(),
            crc: Crc::new(),
            len: 0,
            expected_crc: None,
            expected_len: *size,
        }))
    }
}

/// The compressed bytes of `entry`, of the part `name`: APPNOTE 4.3.7, they
/// follow the local header, 30 bytes, its name and its extra field.
fn data<R: Read + Seek>(
    source: &mut SharedSource<R>,
    entry: &CentralEntry,
    name: &str,
) -> Result<io::Take<SharedSource<R>>> {
    let header: [u8; 30] =
        read_array(source, entry.local_header).map_err(|error| match error.kind() {
            ErrorKind::Corrupt => corrupt(name, "its local header is past the end"),
            _ => error,
        })?;
    if !header.starts_with(&signature::LOCAL_HEADER) {
        return Err(corrupt(name, "its local header is missing"));
    }
    let header_len = 30 + u64::from(u16_at(&header, 26)) + u64::from(u16_at(&header, 28));
    let mut window = source.clone();
    window.position = entry
        .local_header
        .checked_add(header_len)
        .ok_or_else(|| corrupt(name, "its data cannot be found"))?;
    Ok(window.take(entry.compressed_size))
}

/// An entry as the archive stores it, for
/// [`ZipArchive::add_raw_entry`](crate::zip_archive::ZipArchive::add_raw_entry).
pub(crate) struct RawEntry<D> {
    pub(crate) name: String,
    /// The compression method (APPNOTE 4.4.5), whatever it is.
    pub(crate) method: u16,
    /// The general purpose bits to keep (4.4.4): [`METHOD_FLAGS`] and
    /// [`UTF8_NAME`].
    pub(crate) flags: u16,
    pub(crate) crc: u32,
    pub(crate) compressed: u64,
    pub(crate) len: u64,
    /// The `compressed` bytes.
    pub(crate) data: D,
}

/// Bits 0 to 2 of the general purpose flags (APPNOTE 4.4.4): the encryption
/// and the options of the method, which the compressed bytes depend on.
const METHOD_FLAGS: u16 = 0b111;
/// Bit 11 of the general purpose flags: the name is in UTF-8.
const UTF8_NAME: u16 = 1 << 11;

/// The bytes of `name` in an entry with `flags`: the reverse of how the
/// central directory is read, UTF-8 with [`UTF8_NAME`], else IBM code page
/// 437 (APPNOTE 4.4.4, appendix D).
pub(crate) fn name_bytes(name: &str, flags: u16) -> Cow<'_, [u8]> {
    if flags & UTF8_NAME != 0 || name.is_ascii() {
        return Cow::Borrowed(name.as_bytes());
    }
    // A name read without the flag has only characters of the code page.
    name.chars()
        .filter_map(|c| (0..=u8::MAX).find(|&byte| cp437(byte) == c))
        .collect()
}

/// Where the central directory of `end` starts in the source: where the
/// record says, or, with data before the archive, that plus the shift
/// between where it ends and where the record says (spec §9.1).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] if it would start before the source,
/// [`ErrorKind::Io`] if reading fails.
fn central_start<R: Read + Seek>(source: &mut R, end: &End) -> Result<u64> {
    match read_array::<4, _>(source, end.start) {
        Ok(found) if found == signature::CENTRAL_HEADER => return Ok(end.start),
        Err(error) if error.kind() != ErrorKind::Corrupt => return Err(error),
        _ => {}
    }
    end.limit
        .checked_sub(end.size)
        .ok_or_else(|| broken_directory("it is longer than the archive before its end"))
}

/// The entries of the central directory of `end`, starting at `start`, and
/// what they hold in `budget` (spec §10.1): never more than the entries
/// actually read, whatever the count the record declares.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a central directory that ends before its
/// entries or a broken header, [`ErrorKind::MemoryBudgetExceeded`] if the
/// entries do not fit, [`ErrorKind::Io`] if reading fails; nothing stays
/// accounted.
fn read_central<R: Read + Seek>(
    source: &mut R,
    start: u64,
    end: &End,
    budget: &mut MemoryBudget,
) -> Result<(Vec<CentralEntry>, Charge)> {
    let mut entries = Vec::new();
    // The names, and the capacity of `entries` on its own, as `push` wants.
    let mut charge = Charge::default();
    let mut list = Charge::default();
    let shift = start.wrapping_sub(end.start);
    let read = read_entries(
        source,
        start,
        shift,
        end,
        &mut entries,
        &mut list,
        &mut charge,
        budget,
    );
    match read {
        Ok(()) => {
            charge.absorb(&mut list);
            Ok((entries, charge))
        }
        Err(error) => {
            charge.clear(budget);
            list.clear(budget);
            Err(error)
        }
    }
}

/// Reads the entries of [`read_central`] into `entries`, whose capacity
/// `list` holds, with their names in `names`; `shift` is added to every
/// offset, modulo 2^64.
#[expect(
    clippy::too_many_arguments,
    reason = "the two charges are cleared together by the caller on error"
)]
fn read_entries<R: Read + Seek>(
    source: &mut R,
    start: u64,
    shift: u64,
    end: &End,
    entries: &mut Vec<CentralEntry>,
    list: &mut Charge,
    names: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<()> {
    source.seek(SeekFrom::Start(start)).map_err(read_error)?;
    let mut directory = BufReader::new(source.take(end.size));
    let mut read = |bytes: &mut [u8]| {
        directory.read_exact(bytes).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                broken_directory("it ends before its entries")
            } else {
                read_error(error)
            }
        })
    };
    // Of fixed size, at most 64 KiB each: outside the budget.
    let mut raw_name = Vec::new();
    let mut extra = Vec::new();
    for _ in 0..end.entries {
        let mut header = [0; 46];
        read(&mut header)?;
        if !header.starts_with(&signature::CENTRAL_HEADER) {
            return Err(broken_directory("an entry has no signature"));
        }
        raw_name.resize(usize::from(u16_at(&header, 28)), 0);
        read(&mut raw_name)?;
        let flags = u16_at(&header, 8);
        // APPNOTE 4.4.4, appendix D: bit 11 for UTF-8, else IBM 437.
        let name: String = if flags & UTF8_NAME == 0 {
            raw_name.iter().map(|&byte| cp437(byte)).collect()
        } else {
            String::from_utf8_lossy(&raw_name).into_owned()
        };
        // Up to 3 times the raw bytes: the decoded name is what is kept.
        names.add(budget, name.capacity())?;
        extra.resize(usize::from(u16_at(&header, 30)), 0);
        read(&mut extra)?;
        // The comment, skipped through the buffer of the name, decoded by now.
        raw_name.resize(usize::from(u16_at(&header, 32)), 0);
        read(&mut raw_name)?;
        let mut entry = CentralEntry {
            name,
            flags,
            method: u16_at(&header, 10),
            crc: u32_at(&header, 16),
            compressed_size: u32_at(&header, 20).into(),
            size: u32_at(&header, 24).into(),
            local_header: u32_at(&header, 42).into(),
        };
        zip64_extra(&extra, &mut entry)?;
        entry.local_header = entry.local_header.wrapping_add(shift);
        list.push(entries, entry, budget)?;
    }
    Ok(())
}

/// Takes into `entry` the values of its Zip64 extended information extra
/// field (APPNOTE 4.5.3), if `extra` has one: the 64-bit size, compressed
/// size and local header offset, in this order, of those whose 32-bit
/// value is 0xFFFFFFFF.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] if the field is shorter than its values.
fn zip64_extra(extra: &[u8], entry: &mut CentralEntry) -> Result<()> {
    let mut rest = extra;
    // APPNOTE 4.5.1: each block is an id and a size, of 2 bytes each.
    while let Some((head, tail)) = rest.split_first_chunk::<4>() {
        let len = usize::from(u16_at(head, 2));
        let Some((data, next)) = tail.split_at_checked(len) else {
            return Ok(());
        };
        if u16_at(head, 0) == ZIP64_EXTRA {
            let mut values = data
                .as_chunks::<8>()
                .0
                .iter()
                .map(|value| u64::from_le_bytes(*value));
            for field in [
                &mut entry.size,
                &mut entry.compressed_size,
                &mut entry.local_header,
            ] {
                if *field == u64::from(FULL_32) {
                    *field = values
                        .next()
                        .ok_or_else(|| broken_directory("a Zip64 extra field is too short"))?;
                }
            }
            return Ok(());
        }
        rest = next;
    }
    Ok(())
}

/// The character of `byte` in IBM code page 437 (APPNOTE appendix D), from
/// the mapping of the Unicode Consortium (`VENDORS/MICSFT/PC/CP437.TXT`).
fn cp437(byte: u8) -> char {
    const HIGH: [char; 128] = [
        'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', //
        'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', //
        'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', //
        '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', //
        '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', //
        '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', //
        'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', //
        '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{A0}',
    ];
    match byte.checked_sub(0x80) {
        Some(high) => HIGH[usize::from(high)],
        None => char::from(byte),
    }
}

/// The ZIP item name or part name `name` as compared: two names with the
/// same key name the same part. A leading `/`, the difference between `\`
/// and `/` and percent-encoding (ECMA-376 Part 2 §7.3.4–7.3.5) do not count
/// (spec §9.1), nor does the case of ASCII letters (§6.2.2.3).
pub(crate) fn part_key(name: &str) -> Vec<u8> {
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

/// The most bytes an end of central directory record takes: 22, and a
/// comment of at most 65,535 (APPNOTE 4.3.16).
const MAX_END_LEN: u64 = 22 + 0xFFFF;

/// An end of central directory record (APPNOTE 4.3.16), with the values of
/// its Zip64 record (4.3.14) when it has one.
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
        .filter(|(_, record)| record.starts_with(&signature::END))
        .map(|(offset, record)| {
            let at = from + offset as u64;
            let comment = u64::from(u16_at(record, 20));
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
    if !locator.starts_with(&signature::ZIP64_LOCATOR) {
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
        if record.starts_with(&signature::ZIP64_END) {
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

/// An error of the source: the one it carries, if the archive is inside an
/// encrypted xlsx, or [`ErrorKind::Io`].
fn read_error(error: io::Error) -> Error {
    Error::carried_by(&error).unwrap_or_else(|| Error::io("cannot read the ZIP archive", error))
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
    /// (APPNOTE 4.4.7, 4.4.9). Those of an encrypted entry are of its
    /// encrypted bytes: its size in clear comes from the manifest, and it
    /// has no other CRC-32.
    expected_crc: Option<u32>,
    expected_len: u64,
}

impl<R> ZipEntry<R> {
    /// The bytes that the entry must have.
    pub(crate) fn expected_len(&self) -> u64 {
        self.expected_len
    }
}

/// The bytes of an entry as the archive stores them.
enum Body<R> {
    Stored(io::Take<SharedSource<R>>),
    Deflated(DeflateDecoder<io::Take<SharedSource<R>>>),
    /// Over the entry with the encrypted bytes, which checks their CRC-32.
    Encrypted(Box<DeflateDecoder<Deciphered<ZipEntry<R>>>>),
    /// In clear, from the file that took the place of the entry.
    Replaced(io::Take<SharedSource<TempFile>>),
}

impl<R: Read + Seek> Read for ZipEntry<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = match &mut self.body {
            Body::Stored(body) => body.read(buf),
            Body::Replaced(file) => file.read(buf),
            Body::Deflated(body) => body.read(buf),
            // The inflation can end before the encrypted bytes.
            Body::Encrypted(body) => match body.read(buf) {
                Ok(0) if !buf.is_empty() => body.get_mut().finish().map(|()| 0),
                read => read,
            },
        };
        let read = read.map_err(|error| entry_error(&self.name, &error).into_io())?;
        let bytes = buf.get(..read).unwrap_or_default();
        if self.expected_crc.is_some() {
            self.crc.update(bytes);
        }
        self.len = self.len.saturating_add(read as u64);
        let at_end = read == 0 && !buf.is_empty();
        let wrong_crc = || self.expected_crc.is_some_and(|crc| crc != self.crc.sum());
        // Past the size, at once: a deflate stream can expand without bound.
        if self.len > self.expected_len
            || (at_end && (self.len != self.expected_len || wrong_crc()))
        {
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
            .map_err(|error| read_error(error).into_io())?;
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

/// The error of a read of the part `name`: the one that `error` carries, from
/// the source, or [`ErrorKind::Corrupt`] if a decoder found broken data.
pub(crate) fn entry_error(name: &str, error: &io::Error) -> Error {
    Error::carried_by(error).unwrap_or_else(|| corrupt(name, &error.to_string()))
}

/// An [`ErrorKind::Corrupt`] error of the central directory.
fn broken_directory(why: &str) -> Error {
    Error::new(
        ErrorKind::Corrupt,
        format!("the ZIP central directory is broken: {why}"),
    )
}

/// The error for the missing part `part`.
pub(crate) fn missing(part: &str) -> Error {
    Error::new(ErrorKind::Corrupt, "a part of the package is missing").at_part(part)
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
pub(crate) mod tests {
    use std::io::{Cursor, Write};

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    /// A ZIP in memory with `parts` deflated, read from the start: the
    /// package of the unit tests of the readers.
    pub(crate) fn zip<B: AsRef<[u8]>>(parts: &[(&str, B)]) -> Cursor<Vec<u8>> {
        let entries: Vec<_> = parts
            .iter()
            .map(|(name, bytes)| (*name, CompressionMethod::Deflated, bytes.as_ref()))
            .collect();
        Cursor::new(zip_of(&entries))
    }

    /// The archive in `source`, with the default Memory Budget.
    fn open<R: Read + Seek>(source: R) -> ZipSource<R> {
        ZipSource::new(
            source,
            &mut MemoryBudget::new(crate::DEFAULT_MEMORY_BUDGET).unwrap(),
        )
        .unwrap()
    }

    /// A ZIP in memory, each entry with its compression method.
    pub(crate) fn zip_of(entries: &[(&str, CompressionMethod, &[u8])]) -> Vec<u8> {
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
        let mut zip = open(Cursor::new(bytes));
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
        let mut zip = open(Cursor::new(bytes));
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
        let mut zip = open(Cursor::new(bytes));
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
        let mut zip = open(Cursor::new(bytes));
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
        let mut zip = open(Cursor::new(bytes));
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

    // Spec §8, APPNOTE 4.4.9: an entry that holds more than its uncompressed
    // size is a broken file as soon as it passes that size, not at its end:
    // a small deflate stream can expand without bound.
    #[test]
    fn an_entry_past_its_size_is_corrupt_at_once() {
        let content = b"<row/>".repeat(20_000);
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Deflated, &content)]);
        // APPNOTE 4.3.12: the uncompressed size is at offset 24.
        let size = find(&bytes, b"PK\x01\x02") + 24;
        bytes[size..size + 4].copy_from_slice(&10_u32.to_le_bytes());
        let mut zip = open(Cursor::new(bytes));
        let mut entry = zip.entry("a.xml").unwrap().unwrap();
        let mut read = 0;
        let error = loop {
            match entry.read(&mut [0; 16]) {
                Ok(0) => panic!("the entry ended without an error"),
                Ok(n) => read += n,
                Err(error) => break entry_error(error),
            }
        };
        assert!(read <= 10, "{read} bytes read past the size 10");
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("a.xml"));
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
            let mut zip = open(source);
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
        let mut zip = open(Cursor::new(bytes));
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

    /// An archive of `count` empty entries, each with a name of 28 bytes.
    fn entries_of(count: usize) -> Vec<u8> {
        let mut zip = crate::zip_archive::ZipArchive::new(Vec::new());
        for index in 0..count {
            let name = format!("xl/worksheets/sheet{index:05}.xml");
            zip.add_stored_entry(&name, b"").unwrap();
        }
        zip.finish().unwrap()
    }

    // Spec §10.1 (#523 8.18 R15): the central directory costs what it
    // holds in the Memory Budget, given back by `release`: the list of the
    // entries, 56 bytes each, with the capacity it doubles to, and the
    // capacity of each name.
    #[test]
    fn the_central_directory_counts_in_the_budget() {
        assert_eq!(size_of::<CentralEntry>(), 56);
        let mut budget = crate::memory::budget();
        // 8,192 × 56 + 8,192 × 28 = 688,128 bytes, within 1 MiB.
        let zip = ZipSource::new(Cursor::new(entries_of(8_192)), &mut budget).unwrap();
        assert_eq!(budget.used(), 688_128);
        zip.release(&mut budget);
        assert_eq!(budget.used(), 0);
        // One more entry doubles the list: 16,384 × 56 + 8,193 × 28 =
        // 1,146,908 bytes, over 1 MiB.
        let error = ZipSource::new(Cursor::new(entries_of(8_193)), &mut budget)
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(budget.used(), 0);
    }

    // #588: the end record of a small archive declares 65,535 entries, and
    // the central directory has 5. Allocating for the declared count would
    // take 4 MiB of the 1 MiB budget; reading stops at the end of the
    // central directory instead. The fuzz crash itself is
    // fuzz/regressions/xls/r1-zip-central-directory.
    #[test]
    fn a_central_directory_shorter_than_its_count_is_corrupt() {
        let mut bytes = entries_of(5);
        // APPNOTE 4.3.16: the counts are at offsets 8 and 10.
        let end = bytes.len() - 22;
        bytes[end + 8..end + 12].copy_from_slice(&[0xFF; 4]);
        let mut budget = crate::memory::budget();
        let error = ZipSource::new(Cursor::new(bytes), &mut budget)
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
        assert_eq!(budget.used(), 0);
    }

    // Spec §9.1 (#588 D4): with data before the archive every offset moves
    // by where the central directory really is.
    #[test]
    fn data_before_the_archive_are_skipped() {
        let mut bytes = vec![b'x'; 100];
        bytes.extend(zip_of(&[
            ("a.xml", CompressionMethod::Stored, b"<a/>"),
            ("b.xml", CompressionMethod::Deflated, b"<b/>"),
        ]));
        let mut zip = open(Cursor::new(bytes));
        assert_eq!(read_entry(&mut zip, "a.xml").unwrap().unwrap(), b"<a/>");
        assert_eq!(read_entry(&mut zip, "b.xml").unwrap().unwrap(), b"<b/>");
    }

    // Spec §9.1 (#588 D2): a candidate whose central directory is broken
    // gives way to the next one.
    #[test]
    fn a_broken_candidate_gives_way_to_the_next() {
        let mut bytes = zip_of(&[("a.xml", CompressionMethod::Stored, b"<a/>")]);
        // A record in the comment, whose comment ends at the end of the
        // file: tried first, it declares one entry in 0 bytes.
        let stray = end_record(1, 0, 0, b"");
        let len = bytes.len();
        bytes[len - 2..].copy_from_slice(&22_u16.to_le_bytes());
        bytes.extend(stray);
        let mut zip = open(Cursor::new(bytes));
        assert_eq!(read_entry(&mut zip, "a.xml").unwrap().unwrap(), b"<a/>");
        // With no good candidate, the error of the first.
        let error = ZipSource::new(
            Cursor::new(end_record(1, 0, 0, b"")),
            &mut crate::memory::budget(),
        )
        .err()
        .unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert!(error.to_string().contains("central directory"), "{error}");
    }

    /// An archive of one stored entry `hello` (APPNOTE 4.3.7, 4.3.12):
    /// `flags`, `extra` and the sizes and offset `field` in the central
    /// directory header.
    fn one_entry(name: &[u8], flags: u16, extra: &[u8], field: u32) -> Vec<u8> {
        let crc = crc32fast::hash(b"hello");
        let name_len = u16::try_from(name.len()).unwrap();
        let mut bytes = b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0".to_vec();
        bytes.extend(crc.to_le_bytes());
        bytes.extend([5, 0, 0, 0, 5, 0, 0, 0]);
        bytes.extend(name_len.to_le_bytes());
        bytes.extend([0, 0]);
        bytes.extend(name);
        bytes.extend(b"hello");
        let start = u32::try_from(bytes.len()).unwrap();
        bytes.extend(b"PK\x01\x02\x2D\0\x2D\0");
        bytes.extend(flags.to_le_bytes());
        bytes.extend([0; 6]);
        bytes.extend(crc.to_le_bytes());
        bytes.extend(field.to_le_bytes());
        bytes.extend(field.to_le_bytes());
        bytes.extend(name_len.to_le_bytes());
        bytes.extend(u16::try_from(extra.len()).unwrap().to_le_bytes());
        bytes.extend([0; 10]);
        bytes.extend((if field == 5 { 0 } else { field }).to_le_bytes());
        bytes.extend(name);
        bytes.extend(extra);
        let size = u32::try_from(bytes.len()).unwrap() - start;
        bytes.extend(end_record(1, size, start, b""));
        bytes
    }

    // APPNOTE 4.5.3: sizes and offset of 0xFFFFFFFF are in the Zip64 extra
    // field, after any other block (4.5.1).
    #[test]
    fn zip64_extra_fields_give_sizes_and_offset() {
        let mut extra = vec![0x55, 0x54, 1, 0, 0];
        extra.extend([1, 0, 24, 0]);
        extra.extend(5_u64.to_le_bytes());
        extra.extend(5_u64.to_le_bytes());
        extra.extend(0_u64.to_le_bytes());
        let bytes = one_entry(b"a.xml", 0, &extra, 0xFFFF_FFFF);
        let mut zip = open(Cursor::new(bytes));
        assert_eq!(read_entry(&mut zip, "a.xml").unwrap().unwrap(), b"hello");
        // A field shorter than its values.
        let bytes = one_entry(
            b"a.xml",
            0,
            &[1, 0, 8, 0, 5, 0, 0, 0, 0, 0, 0, 0],
            0xFFFF_FFFF,
        );
        let error = ZipSource::new(Cursor::new(bytes), &mut crate::memory::budget())
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // APPNOTE 4.4.4, appendix D: a name is UTF-8 with bit 11, else IBM 437.
    #[test]
    fn names_without_the_utf8_flag_are_cp437() {
        let mut zip = open(Cursor::new(one_entry(b"caff\x8A.xml", 0, b"", 5)));
        assert!(zip.has("caffè.xml"));
        let mut utf8 = open(Cursor::new(one_entry(
            "caffè.xml".as_bytes(),
            0x0800,
            b"",
            5,
        )));
        assert!(utf8.has("caffè.xml"));
        assert_eq!(
            read_entry(&mut zip, "caffè.xml").unwrap().unwrap(),
            b"hello"
        );
        assert_eq!(
            read_entry(&mut utf8, "caffè.xml").unwrap().unwrap(),
            b"hello"
        );
        assert_eq!(cp437(b'a'), 'a');
        assert_eq!(cp437(0xFF), '\u{A0}');
    }

    // Spec §10.1 (#588 D3): an entry costs its decoded name, not its raw
    // bytes, and its place in the list.
    #[test]
    fn the_budget_counts_the_decoded_name() {
        let mut budget = crate::memory::budget();
        // 8 raw bytes; "████.xml" is 4 × 3 + 4 = 16 bytes of UTF-8.
        let zip = ZipSource::new(
            Cursor::new(one_entry(b"\xDB\xDB\xDB\xDB.xml", 0, b"", 5)),
            &mut budget,
        )
        .unwrap();
        assert!(zip.has("████.xml"));
        assert_eq!(budget.used(), 16 + 56);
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
