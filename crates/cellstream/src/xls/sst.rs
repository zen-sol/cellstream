//! The Shared Strings Table of the Streaming Write ([MS-XLS] 2.4.265 SST,
//! 2.4.58 Continue, 2.4.107 `ExtSST`).
//!
//! Strings are appended to an anonymous temporary file and copied into the
//! `Workbook` stream at `finish()`. The byte length of the SST and of its
//! Continue records is known at any time without a second pass: the same
//! [`Packer`] that writes the records counts them while strings are added.
//! Deduplication uses a cache of whole strings counted in the Memory
//! Budget up to half of it and at most 2 MiB; then the cache freezes and
//! new strings are appended even if repeated (spec §10.2).

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use std::mem::take;

use super::record::{Chars, MAX_DATA, Record, kind};
use super::strings::{HIGH_BYTE, RICH};
use super::styles::Styles;
use crate::error::fit;
use crate::memory::MemoryBudget;
use crate::process::Owned;
use crate::string_cache::{Entry, StringCache, write_failed};
use crate::temp::TempFile;
use crate::{Error, ErrorKind, Font, Result, RichText};

/// [MS-XLS] 2.4.107 `ExtSST`: `dsst` is `cstUnique / 128 + 1`, at least 8.
const DSST_DIVISOR: u32 = 128;
const MIN_DSST: u32 = 8;
/// The most strings in the table: beyond them `dsst` exceeds 16 bits
/// (spec §9.2).
pub(super) const MAX_UNIQUE: u32 = u16::MAX as u32 * DSST_DIVISOR - 1;
/// Bytes of an `ExtSST` record without its `ISSTInf`, header included, and
/// of one [MS-XLS] 2.5.167 `ISSTInf`.
const EXT_SST_FIXED_LEN: u64 = 4 + 2;
const ISST_INF_LEN: u64 = 8;

/// A [MS-XLS] 2.5.132 `FormatRun`: where a run starts, in UTF-16 units, and
/// the `FontIndex` of its Font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FormatRun {
    ich: u16,
    ifnt: u16,
}

/// The bytes of a [`FormatRun`].
const RUN_LEN: usize = 4;

/// The `FormatRun` of `rich` (spec §9.2): each run has its whole Font, but a
/// first one without a Font, which is that of the Cell and needs none.
/// `ifnt` gives the `FontIndex` of a run from its Font, `None` for that of the
/// Cell. A run without text is left out.
///
/// # Errors
///
/// Those of `ifnt`.
pub(super) fn format_runs(
    rich: &RichText,
    mut ifnt: impl FnMut(Option<&Font>) -> Result<u16>,
) -> Result<Vec<FormatRun>> {
    let mut runs = Vec::new();
    let mut ich = 0;
    for run in rich.runs().iter().filter(|run| !run.text.is_empty()) {
        let font = match &run.font {
            None if ich == 0 => None,
            font => Some(ifnt(font.as_ref())?),
        };
        if let Some(ifnt) = font {
            let ich = fit(ich, "ich")?;
            runs.push(FormatRun { ich, ifnt });
        }
        ich += run.text.encode_utf16().count();
    }
    Ok(runs)
}

/// The [`format_runs`] of `rich` in a Cell of a Writer whose Style has the
/// Font `cell`, with their Fonts added to `styles`.
///
/// # Errors
///
/// Those of the Font of a Style.
pub(super) fn written_runs(
    rich: &RichText,
    cell: Option<&Font>,
    styles: &mut Styles,
    budget: &mut MemoryBudget,
) -> Result<Vec<FormatRun>> {
    let cell = &cell.cloned().unwrap_or_default();
    format_runs(rich, |font| match font {
        Some(font) => styles.run_font(&font.over(cell), budget),
        None => styles.run_font(cell, budget),
    })
}

/// The key of `text` with `runs` in the cache.
fn key<'t>(text: &'t str, runs: &[FormatRun]) -> (Cow<'t, str>, Entry) {
    if runs.is_empty() {
        return (Cow::Borrowed(text), Entry::Text);
    }
    // The count first, to tell the runs from a text like them.
    let mut key = format!("{} ", runs.len());
    for FormatRun { ich, ifnt } in runs {
        let _ = write!(key, "{ich} {ifnt} ");
    }
    key.push_str(text);
    (Cow::Owned(key), Entry::Rich)
}

/// The strings of a Workbook being written.
pub(crate) struct SharedStrings {
    file: BufWriter<Owned<TempFile>>,
    /// Number of strings in the table: `cstUnique`.
    unique: u32,
    /// Number of references from cells: `cstTotal`.
    total: u32,
    cache: StringCache,
    packer: Packer,
}

impl SharedStrings {
    pub(crate) fn new(file: TempFile) -> Self {
        Self {
            file: BufWriter::new(Owned::new(file)),
            unique: 0,
            total: 0,
            cache: StringCache::default(),
            packer: Packer::new(),
        }
    }

    /// The index of `text` with `runs` in the table, appending it if needed.
    /// `text` has at most 32,767 UTF-16 units (checked by the caller).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if the temporary file fails.
    pub(super) fn add(
        &mut self,
        text: &str,
        runs: &[FormatRun],
        budget: &mut MemoryBudget,
    ) -> Result<u32> {
        let file = &mut self.file;
        let packer = &mut self.packer;
        let (unique, total) = (&mut self.unique, &mut self.total);
        let (key, entry) = key(text, runs);
        self.cache.add(&key, entry, unique, total, budget, || {
            let chars = Chars::new(text);
            let runs: Vec<u8> = runs
                .iter()
                .flat_map(|run| [run.ich.to_le_bytes(), run.ifnt.to_le_bytes()])
                .flatten()
                .collect();
            let placed = packer
                .string(&chars, &runs, &mut None)
                .map_err(write_failed)?;
            for bytes in [placed.head(), &chars.bytes, &runs] {
                file.write_all(bytes).map_err(write_failed)?;
            }
            Ok(())
        })
    }

    /// Counts `text` with `runs` among the `new` entries of a row unless it is
    /// in the cache, even when repeated in the row (spec §9.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded) if the
    /// table has no room for it.
    pub(super) fn check_room(&self, text: &str, runs: &[FormatRun], new: &mut u32) -> Result<()> {
        // Any string that is not in the cache is a new entry of the table.
        let (key, entry) = key(text, runs);
        if self.cache.get(&key, entry).is_none() {
            *new += 1;
        }
        if *new > self.room() {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                "a string beyond the 8,388,479 of the xls shared strings table",
            ));
        }
        Ok(())
    }

    /// New entries the table still takes: `dsst`, `cstUnique / 128 + 1`,
    /// is 16 bits ([MS-XLS] 2.4.107; spec §9.2).
    pub(crate) fn room(&self) -> u32 {
        MAX_UNIQUE - self.unique
    }

    /// `dsst` of [MS-XLS] 2.4.107: strings per `ExtSST` bucket.
    fn bucket(&self) -> u32 {
        bucket_of(self.unique)
    }

    /// The strings added, each once, and the Cells that take them.
    pub(super) fn counts(&self) -> (u32, u32) {
        (self.unique, self.total)
    }

    /// Bytes of the SST record and its Continue records, headers included.
    pub(crate) fn sst_len(&self) -> u64 {
        self.packer.total()
    }

    /// Bytes of the `ExtSST` record, header included.
    pub(crate) fn ext_sst_len(&self) -> u64 {
        EXT_SST_FIXED_LEN + ISST_INF_LEN * u64::from(self.unique.div_ceil(self.bucket()))
    }

    /// Writes SST, its Continue records and `ExtSST` to `out`, where the SST
    /// record starts at `offset` in the `Workbook` stream.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading the temporary file
    /// or writing `out` fails.
    pub(crate) fn write_to(self, out: &mut dyn Write, offset: u64) -> Result<()> {
        let mut this = self;
        let bucket = this.bucket();
        // [MS-XLS] 2.4.265: cstTotal and cstUnique open the SST record.
        let mut head = Vec::new();
        head.extend(this.total.to_le_bytes());
        head.extend(this.unique.to_le_bytes());
        let mut infos = Vec::new();
        this.append(
            Packer::continuing(head, true),
            out,
            (0, bucket),
            offset,
            &mut infos,
        )?;
        let failed = |source| Error::io("cannot copy the shared strings to the output", source);
        ext_sst(bucket, &infos)?.write_to(out).map_err(failed)
    }

    /// Writes to `out` the record of `packer` and the strings added after it,
    /// the first of which is the `first`th of the table, and returns the bytes
    /// written. `offset` is the stream position of that record; the `ISSTInf`
    /// of each string that starts a portion of `dsst` goes to `infos`.
    ///
    /// # Errors
    ///
    /// Those of [`write_to`](Self::write_to).
    pub(super) fn append(
        &mut self,
        mut packer: Packer,
        out: &mut dyn Write,
        (first, dsst): (u32, u32),
        offset: u64,
        infos: &mut Vec<(u32, u16)>,
    ) -> Result<u64> {
        self.file.flush().map_err(write_failed)?;
        let failed = |source| Error::io("cannot copy the shared strings to the output", source);
        let file = self.file.get_mut().get_mut();
        file.seek(SeekFrom::Start(0)).map_err(failed)?;
        let mut input = BufReader::new(file);
        let mut sink = Some(out);
        // One buffer for every string, not an allocation each (#861).
        let mut chars = Chars::new("");
        for index in 0..self.unique {
            let mut head = [0_u8; 3];
            input.read_exact(&mut head).map_err(failed)?;
            chars.count = usize::from(u16::from_le_bytes([head[0], head[1]]));
            chars.high_byte = head[2] & HIGH_BYTE != 0;
            let mut run_count = [0; 2];
            if head[2] & RICH != 0 {
                input.read_exact(&mut run_count).map_err(failed)?;
            }
            chars.bytes.resize(chars.count * chars.width(), 0);
            input.read_exact(&mut chars.bytes).map_err(failed)?;
            let mut runs = vec![0; usize::from(u16::from_le_bytes(run_count)) * RUN_LEN];
            input.read_exact(&mut runs).map_err(failed)?;
            let placed = packer.string(&chars, &runs, &mut sink).map_err(failed)?;
            if (first + index) % dsst == 0 {
                // [MS-XLS] 2.5.167 ISSTInf; cbOffset counts from the start of
                // the record header (spec §9.2).
                let ib = offset + placed.record + placed.in_record;
                infos.push((
                    fit::<u32, _>(ib, "ib")?,
                    fit::<u16, _>(placed.in_record, "cbOffset")?,
                ));
            }
        }
        let written = packer.total();
        packer.finish(&mut sink).map_err(failed)?;
        Ok(written)
    }
}

/// `dsst` of [MS-XLS] 2.4.107 for a table of `unique` strings.
pub(super) fn bucket_of(unique: u32) -> u32 {
    (unique / DSST_DIVISOR + 1).max(MIN_DSST)
}

/// The [MS-XLS] 2.4.107 `ExtSST` of `dsst` and the `ib` and `cbOffset` of each
/// portion.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a `dsst` past 16 bits.
pub(super) fn ext_sst(dsst: u32, infos: &[(u32, u16)]) -> Result<Record> {
    let mut record = Record::new(kind::EXT_SST).u16(fit(dsst, "dsst")?);
    for &(ib, cb_offset) in infos {
        record = record.u32(ib).u16(cb_offset).u16(0);
    }
    Ok(record)
}

/// Lays strings out in an SST record followed by Continue records, writing
/// them when it has a sink and only counting otherwise.
///
/// [MS-XLS] 2.5.293: the header of a string (`cch`, the flags and `cRun`) is
/// never split; the characters split at a character boundary and the Continue
/// record repeats `fHighByte` in its first byte; the format runs split between
/// one and the next, and the Continue record repeats nothing, as Excel writes
/// them (`sst-rich-continue.xls`, spec §9.2).
pub(super) struct Packer {
    /// Bytes of the records already closed, headers included.
    closed: u64,
    /// Data of the open record; only its length when counting.
    buf: Vec<u8>,
    /// Data length of the open record.
    used: usize,
    /// Whether the open record is the SST record or a Continue record.
    first: bool,
}

/// Where [`Packer`] placed a string, and its header.
struct Placed {
    /// The offset of its record from the start of the SST record.
    record: u64,
    /// The offset of its header from that of its record.
    in_record: u64,
    /// `cch`, the flags and `cRun`, which only a string with runs has. Not a
    /// `Vec`: two allocations per string were 2% of a write (#861).
    head: [u8; 5],
    head_len: usize,
}

impl Placed {
    fn head(&self) -> &[u8] {
        &self.head[..self.head_len]
    }
}

impl Packer {
    fn new() -> Self {
        Self {
            closed: 0,
            buf: Vec::new(),
            // cstTotal and cstUnique.
            used: 8,
            first: true,
        }
    }

    /// A packer that goes on in a record with `data`: the `SST` record if
    /// `sst`, otherwise a `Continue`.
    pub(super) fn continuing(data: Vec<u8>, sst: bool) -> Self {
        Self {
            closed: 0,
            used: data.len(),
            buf: data,
            first: sst,
        }
    }

    /// Bytes of all records, the open one included.
    fn total(&self) -> u64 {
        self.closed + 4 + self.used as u64
    }

    /// Places one string with the bytes of its format runs, `runs`.
    fn string(
        &mut self,
        chars: &Chars,
        runs: &[u8],
        sink: &mut Option<&mut dyn Write>,
    ) -> io::Result<Placed> {
        let too_long = |what| io::Error::new(io::ErrorKind::InvalidInput, what);
        let cch = u16::try_from(chars.count).map_err(|_| too_long("string over 65,535 units"))?;
        let [cch_low, cch_high] = cch.to_le_bytes();
        let flags = if chars.high_byte { HIGH_BYTE } else { 0 };
        let mut head = [cch_low, cch_high, flags, 0, 0];
        let mut head_len = 3;
        if !runs.is_empty() {
            head[2] |= RICH;
            let count = u16::try_from(runs.len() / RUN_LEN)
                .map_err(|_| too_long("string over 65,535 runs"))?;
            head[3..].copy_from_slice(&count.to_le_bytes());
            head_len = head.len();
        }
        let width = chars.width();
        let first_char = if chars.count > 0 { width } else { 0 };
        if self.used + head_len + first_char > MAX_DATA {
            self.close(sink)?;
        }
        let placed = Placed {
            record: self.closed,
            in_record: 4 + self.used as u64,
            head,
            head_len,
        };
        self.push(sink, placed.head());
        let mut written = 0;
        while written < chars.bytes.len() {
            let room = (MAX_DATA - self.used) / width * width;
            if room == 0 {
                self.close(sink)?;
                self.push(sink, &[u8::from(chars.high_byte)]);
                continue;
            }
            let n = room.min(chars.bytes.len() - written);
            self.push(sink, &chars.bytes[written..written + n]);
            written += n;
        }
        for run in runs.chunks(RUN_LEN) {
            if self.used + RUN_LEN > MAX_DATA {
                self.close(sink)?;
            }
            self.push(sink, run);
        }
        Ok(placed)
    }

    fn push(&mut self, sink: &Option<&mut dyn Write>, bytes: &[u8]) {
        if sink.is_some() {
            self.buf.extend(bytes);
        }
        self.used += bytes.len();
    }

    /// Closes the open record and opens a Continue record.
    fn close(&mut self, sink: &mut Option<&mut dyn Write>) -> io::Result<()> {
        self.flush(sink)?;
        self.closed += 4 + self.used as u64;
        self.used = 0;
        self.first = false;
        Ok(())
    }

    /// Writes the open record, if there is a sink.
    fn flush(&mut self, sink: &mut Option<&mut dyn Write>) -> io::Result<()> {
        if let Some(out) = sink {
            let kind = if self.first {
                kind::SST
            } else {
                kind::CONTINUE
            };
            let record = Record {
                kind,
                data: take(&mut self.buf),
            };
            record.write_to(out)?;
        }
        Ok(())
    }

    fn finish(mut self, sink: &mut Option<&mut dyn Write>) -> io::Result<()> {
        self.flush(sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;
    use crate::xls::test_records::split_records;

    fn table() -> SharedStrings {
        SharedStrings::new(crate::temp::temp_file(&std::env::temp_dir()).unwrap())
    }

    /// The records of `bytes`: (type, data).
    fn records(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
        split_records(bytes)
            .into_iter()
            .map(|(_, kind, data)| (kind, data))
            .collect()
    }

    /// Reads the strings back from SST and Continue records, following
    /// [MS-XLS] 2.5.293.
    fn read_strings(records: &[(u16, Vec<u8>)]) -> (u32, u32, Vec<String>) {
        assert_eq!(records[0].0, kind::SST);
        let mut data: Vec<&[u8]> = records
            .iter()
            .take_while(|(k, _)| *k != kind::EXT_SST)
            .enumerate()
            .map(|(i, (k, d))| {
                assert_eq!(*k, if i == 0 { kind::SST } else { kind::CONTINUE });
                d.as_slice()
            })
            .collect();
        data.reverse();
        let mut current = data.pop().unwrap();
        let total = u32::from_le_bytes(current[0..4].try_into().unwrap());
        let unique = u32::from_le_bytes(current[4..8].try_into().unwrap());
        current = &current[8..];
        let mut strings = Vec::new();
        for _ in 0..unique {
            if current.is_empty() {
                current = data.pop().unwrap();
            }
            assert!(current.len() >= 3, "string header split");
            let count = usize::from(u16::from_le_bytes([current[0], current[1]]));
            let mut high = current[2] == 1;
            current = &current[3..];
            let mut units = Vec::new();
            while units.len() < count {
                if current.is_empty() {
                    current = data.pop().unwrap();
                    high = current[0] == 1;
                    current = &current[1..];
                }
                if high {
                    units.push(u16::from_le_bytes([current[0], current[1]]));
                    current = &current[2..];
                } else {
                    units.push(u16::from(current[0]));
                    current = &current[1..];
                }
            }
            strings.push(String::from_utf16(&units).unwrap());
        }
        assert!(current.is_empty() && data.is_empty(), "bytes left over");
        (total, unique, strings)
    }

    fn write(table: SharedStrings, offset: u64) -> Vec<u8> {
        let (sst_len, ext_len) = (table.sst_len(), table.ext_sst_len());
        let mut bytes = Vec::new();
        table.write_to(&mut bytes, offset).unwrap();
        assert_eq!(bytes.len() as u64, sst_len + ext_len, "declared length");
        bytes
    }

    // [MS-XLS] 2.4.265 SST with no string, then 2.4.107 ExtSST.
    #[test]
    fn empty_table() {
        let bytes = write(table(), 0);
        let records = records(&bytes);
        assert_eq!(records.len(), 2);
        assert_eq!(read_strings(&records), (0, 0, vec![]));
        // [MS-XLS] 2.4.107: dsst 8 and no bucket.
        assert_eq!(records[1], (kind::EXT_SST, vec![8, 0]));
    }

    // [MS-XLS] 2.4.265 SST: `cstTotal` counts every use, `cstUnique` each
    // string once.
    #[test]
    fn repeated_strings_share_an_index() {
        let mut budget = budget();
        let mut table = table();
        assert_eq!(table.add("a", &[], &mut budget).unwrap(), 0);
        assert_eq!(table.add("b", &[], &mut budget).unwrap(), 1);
        assert_eq!(table.add("a", &[], &mut budget).unwrap(), 0);
        let records = records(&write(table, 0));
        assert_eq!(read_strings(&records), (3, 2, vec!["a".into(), "b".into()]));
    }

    // Spec §9.2: `dsst` of `ExtSST` is 16 bits, so the table holds at most
    // 8,388,479 strings, and a string outside the cache is a new one.
    #[test]
    fn room_ends_where_dsst_overflows() {
        let mut budget = budget();
        let mut table = table();
        table.add("cached", &[], &mut budget).unwrap();
        table.unique = 8_388_478;
        let mut new = 0;
        table.check_room("cached", &[], &mut new).unwrap();
        table.check_room("other", &[], &mut new).unwrap();
        table.check_room("cached", &[], &mut new).unwrap();
        let error = table.check_room("other", &[], &mut new).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        table.unique = 8_388_479;
        assert_eq!(table.room(), 0);
        assert_eq!(table.bucket(), 65_535);
        table.unique += 1;
        assert_eq!(table.bucket(), 65_536);
    }

    // Spec §10.2: when the cache is full new strings are appended as
    // duplicates, and the ones already cached stay deduplicated.
    #[test]
    fn full_cache_freezes() {
        let mut budget = budget();
        budget.reserve(crate::MIN_MEMORY_BUDGET / 2 - 200).unwrap();
        let mut table = table();
        assert_eq!(table.add("kept", &[], &mut budget).unwrap(), 0);
        let long = "x".repeat(300);
        assert_eq!(table.add(&long, &[], &mut budget).unwrap(), 1);
        assert_eq!(table.add(&long, &[], &mut budget).unwrap(), 2);
        assert_eq!(table.add("kept", &[], &mut budget).unwrap(), 0);
        let records = records(&write(table, 0));
        assert_eq!(read_strings(&records).1, 3);
    }

    // Spec §10.2: the cache never takes more than half of the budget, so the
    // structures that cannot freeze always find room.
    #[test]
    fn cache_stops_at_half_of_the_budget() {
        let mut budget = budget();
        let mut table = table();
        for i in 0..100_000 {
            table
                .add(&format!("{i:06}{}", "x".repeat(50)), &[], &mut budget)
                .unwrap();
        }
        assert!(table.cache.is_frozen());
        assert!(budget.used() <= budget.limit() / 2, "{}", budget.used());
    }

    // [MS-XLS] 2.5.293: long strings continue in Continue records with the
    // fHighByte byte repeated, compressed or not.
    #[test]
    fn long_strings_split_across_continue_records() {
        let mut budget = budget();
        let mut table = table();
        let strings = [
            "a".repeat(32_767),
            "€".repeat(32_767),
            "short".into(),
            "é".repeat(20_000),
            String::new(),
            "日本".repeat(5000),
        ];
        for s in &strings {
            table.add(s, &[], &mut budget).unwrap();
        }
        let records = records(&write(table, 0));
        assert!(records.len() > 10);
        assert_eq!(read_strings(&records).2, strings);
    }

    // [MS-XLS] 2.5.293: a header that does not fit with one character moves
    // whole to the next Continue record.
    #[test]
    fn string_header_is_never_split() {
        for filler in 8205..8221 {
            let mut budget = budget();
            let mut table = table();
            // The SST record holds 8 bytes, then 3 + filler.
            table.add(&"f".repeat(filler), &[], &mut budget).unwrap();
            table.add("€x", &[], &mut budget).unwrap();
            table.add("y", &[], &mut budget).unwrap();
            let records = records(&write(table, 0));
            let (_, _, strings) = read_strings(&records);
            assert_eq!(strings[1], "€x", "filler {filler}");
        }
    }

    // [MS-XLS] 2.4.107, 2.5.167: one ISSTInf per dsst strings, pointing at
    // the header of the first string of the bucket; cbOffset counts from
    // the start of the record header (spec §9.2).
    #[test]
    fn ext_sst_points_at_each_bucket() {
        let mut budget = budget();
        let mut table = table();
        let strings: Vec<String> = (0..3000)
            .map(|i| format!("{i:0>5}{}", "z".repeat(i % 50)))
            .collect();
        for s in &strings {
            table.add(s, &[], &mut budget).unwrap();
        }
        let offset = 1000;
        let bytes = write(table, offset);
        let records = records(&bytes);
        let (_, ext) = records.last().unwrap();
        let dsst = u16::from_le_bytes([ext[0], ext[1]]);
        assert_eq!(dsst, 3000 / 128 + 1);
        let infos = (ext.len() - 2) / 8;
        assert_eq!(infos, 3000_usize.div_ceil(usize::from(dsst)));
        for k in 0..infos {
            let info = &ext[2 + 8 * k..10 + 8 * k];
            let ib = u64::from(u32::from_le_bytes(info[0..4].try_into().unwrap()));
            let cb_offset = u64::from(u16::from_le_bytes([info[4], info[5]]));
            let at = usize::try_from(ib - offset).unwrap();
            // The record header is cbOffset bytes before the string.
            let header = at - usize::try_from(cb_offset).unwrap();
            let record_kind = u16::from_le_bytes([bytes[header], bytes[header + 1]]);
            assert!(record_kind == kind::SST || record_kind == kind::CONTINUE);
            let expected = &strings[k * usize::from(dsst)];
            let cch = usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
            assert_eq!(cch, expected.len());
            assert_eq!(&bytes[at + 3..at + 3 + 5], &expected.as_bytes()[..5]);
        }
    }
}
