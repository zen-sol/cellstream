//! The order of the Cells of an xls Sheet when reading (spec §9.2): one pass
//! on the headers of the records tells whether they come in order, and an
//! external sort in the Memory Budget puts them in order when they do not.
//!
//! The records read here are those of [MS-XLS] 2.4.21 `BOF`, 2.4.103 `EOF`,
//! 2.4.53 `ColInfo`, 2.4.89 `DefColWidth` and 2.4.98 `DxGCol`; the Cells of 2.4.20 `Blank`, 2.4.24 `BoolErr`,
//! 2.4.127 `Formula`, 2.4.148 `Label`, 2.4.149 `LabelSst`, 2.4.174
//! `MulBlank`, 2.4.175 `MulRk`, 2.4.180 `Number`, 2.4.220 `RK` and `RString`
//! (not in [MS-XLS], spec §9.2); what follows a `Formula`, 2.4.4 `Array`,
//! 2.4.260 `ShrFmla`, 2.4.268 `String` and 2.4.319 `Table`; and 2.4.58
//! `Continue`.

use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::record::kind;
use super::records::{Records, broken};
use super::rows::{COL_INFO, GRID, RK_REC};
use crate::le::u16_at;
use crate::memory::{Charge, MemoryBudget};
use crate::temp::{TempFile, temp_file};
use crate::{Error, ErrorKind, Result};

/// The bytes read at a time by the pass on the headers.
const HEADERS_CHUNK: usize = 64 * 1024;
/// The header of a record, then what the pass reads of its data: the row and
/// column of a Cell, or a `ColInfo`. A `Blank`, the shortest Cell, and the
/// EOF after it take as much.
const HEAD: usize = 4 + COL_INFO;
/// What a `MulRk` and a `MulBlank` hold besides their entries: the row and
/// `colFirst` before them, `colLast` after.
const MUL_ENDS: usize = 6;
/// The size of the entries of a `MulBlank`, an XF index each.
const IXFE: usize = 2;
/// The most bytes of Cells sorted in RAM at a time; their buffers, which
/// double, take up to twice as much.
const RUN: usize = 2 * 1024 * 1024;
/// The sorted runs merged at a time, each read through a buffer of 8 KiB.
const FAN_IN: usize = 16;

/// Whether the Cells of the Sheet come in order from the current record of
/// `records` on, each after the previous one; `records` stays where it is.
/// `width` takes the kind and the data of each record of a width on the way
/// ([`width_len`]).
///
/// The pass ends at the first step back, or at a record that the reading of
/// the rows refuses: the error comes from there, in its place.
///
/// # Errors
///
/// [`ErrorKind::Io`] if reading fails; the errors of `width`.
pub(super) fn cells_in_order<R: Read + Seek>(
    records: &mut Records<R>,
    width: impl FnMut(u16, &[u8]) -> Result<()>,
) -> Result<bool> {
    let mark = records.mark();
    records.seek(records.record_start())?;
    let in_order = scan(records, width);
    records.restore(&mark)?;
    in_order
}

/// The bytes read of a record that gives column widths; `None` for the
/// others.
pub(super) fn width_len(record: u16) -> Option<usize> {
    match record {
        kind::COL_INFO => Some(COL_INFO),
        kind::DEF_COL_WIDTH | kind::DX_GCOL => Some(2),
        _ => None,
    }
}

fn scan<R: Read>(
    records: &mut Records<R>,
    mut width: impl FnMut(u16, &[u8]) -> Result<()>,
) -> Result<bool> {
    let mut chunk = vec![0; HEADERS_CHUNK];
    // The bytes read into `chunk`, and where the next record starts, which
    // can be past them.
    let (mut len, mut at) = (0, 0);
    // The row and column of the last Cell; the substreams nested here.
    let (mut last, mut depth) = (None, 0_usize);
    loop {
        if at + HEAD > len {
            // What is left moves to the start of the chunk.
            let left = len.saturating_sub(at);
            chunk.copy_within(len - left..len, 0);
            at -= len - left;
            len = left;
            while at + HEAD > len {
                if at >= len {
                    at -= len;
                    len = 0;
                }
                match records.read_ahead(&mut chunk[len..]) {
                    Ok(read) if read > 0 => len += read,
                    Err(error) if error.kind() != ErrorKind::Corrupt => return Err(error),
                    // No Cell with an EOF after it fits in what is left, but
                    // a default width does.
                    _ => {
                        if let Some(left @ [_, _, 2, 0, _, _, ..]) = chunk.get(at..len)
                            && depth == 0
                            && width_len(u16_at(left, 0)) == Some(2)
                        {
                            width(u16_at(left, 0), &left[4..6])?;
                        }
                        return Ok(true);
                    }
                }
            }
        }
        let head = &chunk[at..at + HEAD];
        let (record, size) = (u16_at(head, 0), usize::from(u16_at(head, 2)));
        at += 4 + size;
        let cells = match record {
            kind::EOF if depth == 0 => return Ok(true),
            kind::EOF => {
                depth -= 1;
                continue;
            }
            kind::BOF => {
                depth += 1;
                continue;
            }
            _ if depth > 0 => continue,
            _ if let Some(read) = width_len(record) => {
                if size < read {
                    return Ok(true);
                }
                width(record, &head[4..4 + read])?;
                continue;
            }
            kind::MUL_RK => size.saturating_sub(MUL_ENDS) / RK_REC,
            kind::MUL_BLANK => size.saturating_sub(MUL_ENDS) / IXFE,
            _ if is_cell(record) => 1,
            _ => continue,
        };
        if size < 4 {
            return Ok(true);
        }
        if cells == 0 {
            continue;
        }
        let (row, column) = (u16_at(head, 4), u16_at(head, 6));
        let Ok(last_column) = u16::try_from(usize::from(column) + cells - 1) else {
            return Ok(true);
        };
        if last >= Some((row, column)) {
            return Ok(false);
        }
        last = Some((row, last_column));
    }
}

/// Whether `record` holds Cells: it starts with the row and column of the
/// first one.
pub(super) fn is_cell(record: u16) -> bool {
    matches!(
        record,
        kind::MUL_RK
            | kind::MUL_BLANK
            | kind::NUMBER
            | kind::RK
            | kind::LABEL_SST
            | kind::FORMULA
            | kind::BLANK
            | kind::BOOL_ERR
            | kind::LABEL
            | kind::RSTRING
    )
}

/// The key of a Cell, in the order of the rows and columns, with a blank
/// Cell after the others at its place.
fn key(row: u16, column: u16, blank: bool) -> u64 {
    (u64::from(row) << 17) | (u64::from(column) << 1) | u64::from(blank)
}

/// The order of the Cells, where the first one at a place is the one that
/// counts, for the Cell of `key` at `position` in the file. Spec §9.2 (user
/// decision, #792; `repeated-cells.xls`): as in Excel, the first Cell with a
/// content, or the last one when all are blank.
fn order(key: u64, position: usize) -> (u64, usize) {
    (key, if key & 1 == 1 { !position } else { position })
}

/// The row and column of a key, equal for the Cells at one place.
fn place(key: u64) -> u64 {
    key >> 1
}

/// The external sort of the Cells of a Sheet. Runs of Cells sorted in RAM go
/// to a temporary file and are merged, [`FAN_IN`] at a time, into the
/// records of the Cells in order.
///
/// In a run each Cell is its key (`u64`), the length of its records (`u64`)
/// and the records, with what follows a `Formula` up to the next record
/// that is not part of it.
pub(super) struct CellSorter {
    temp_dir: PathBuf,
    /// The records of the Cells in RAM.
    bytes: Vec<u8>,
    bytes_charge: Charge,
    /// The key of each Cell in RAM and where its records are.
    cells: Vec<(u64, Range<usize>)>,
    cells_charge: Charge,
    /// The bytes in RAM that become a run.
    room: usize,
    runs: BufWriter<TempFile>,
    /// Where each run ends in `runs`.
    ends: Vec<u64>,
    ends_charge: Charge,
}

impl CellSorter {
    /// An empty sorter with its temporary files in `temp_dir`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if the temporary file cannot be created.
    pub(super) fn new(temp_dir: &Path, budget: &MemoryBudget) -> Result<Self> {
        Ok(Self {
            temp_dir: temp_dir.to_path_buf(),
            bytes: Vec::new(),
            bytes_charge: Charge::default(),
            cells: Vec::new(),
            cells_charge: Charge::default(),
            // Buffers that double stay within half of what is free.
            room: RUN.min((budget.limit() - budget.used()) / 4),
            runs: BufWriter::new(temp_file(temp_dir)?),
            ends: Vec::new(),
            ends_charge: Charge::default(),
        })
    }

    /// Adds the Cells of `record`, the current one of `records`, and moves to
    /// the record after them, which it returns; `record` [`is_cell`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a record cut short or an entry past column
    /// 65,535; [`ErrorKind::MemoryBudgetExceeded`] if a Cell does not fit;
    /// [`ErrorKind::Io`] if reading, or writing the temporary file, fails.
    pub(super) fn add<R: Read>(
        &mut self,
        record: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<u16>> {
        match record {
            kind::MUL_RK => self.add_many(kind::RK, RK_REC, records, budget)?,
            kind::MUL_BLANK => self.add_many(kind::BLANK, IXFE, records, budget)?,
            _ => return self.add_one(record, records, budget),
        }
        records.next()
    }

    /// The Cell of `record`, with what follows a `Formula`: its master and
    /// the String of its Cached Result.
    fn add_one<R: Read>(
        &mut self,
        record: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<u16>> {
        self.make_room(budget)?;
        let start = self.bytes.len();
        if records.left() < 4 {
            return Err(broken("the record of a Cell has no row and column"));
        }
        self.copy_record(record, records, budget)?;
        let head = &self.bytes[start..];
        let key = key(u16_at(head, 4), u16_at(head, 6), record == kind::BLANK);
        let mut next = records.next()?;
        if record == kind::FORMULA {
            while let Some(follower @ (kind::SHR_FMLA | kind::ARRAY | kind::TABLE | kind::STRING)) =
                next
            {
                self.copy_record(follower, records, budget)?;
                next = records.next()?;
            }
        }
        self.end_cell(key, start, budget)?;
        Ok(next)
    }

    /// The Cells of a `MulRk` or a `MulBlank`, each as a `single` record of
    /// its own with its entry of `size` bytes; the entries present count, as
    /// in [`SheetRows`](super::rows::SheetRows).
    fn add_many<R: Read>(
        &mut self,
        single: u16,
        size: usize,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut head = [0; 4];
        records.read(&mut head)?;
        let (row, first) = (u16_at(&head, 0), u16_at(&head, 2));
        let mut columns = u32::from(first)..;
        while records.left() >= size + 2 {
            let column = columns.next().and_then(|column| u16::try_from(column).ok());
            let column = column.ok_or_else(|| broken(GRID))?;
            let mut entry = [0; RK_REC];
            records.read(&mut entry[..size])?;
            self.make_room(budget)?;
            let start = self.bytes.len();
            self.push_header(single, 4 + size, budget)?;
            self.bytes.extend(row.to_le_bytes());
            self.bytes.extend(column.to_le_bytes());
            self.bytes.extend(&entry[..size]);
            self.end_cell(key(row, column, single == kind::BLANK), start, budget)?;
        }
        Ok(())
    }

    /// Copies `record`, the current one of `records`, with its Continue
    /// records.
    fn copy_record<R: Read>(
        &mut self,
        mut record: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            let size = records.left();
            self.push_header(record, size, budget)?;
            let start = self.bytes.len();
            self.bytes.resize(start + size, 0);
            records.read(&mut self.bytes[start..])?;
            if !records.next_fragment()? {
                return Ok(());
            }
            record = kind::CONTINUE;
        }
    }

    /// The header of a `record` of `size` bytes, with room for them.
    fn push_header(&mut self, record: u16, size: usize, budget: &mut MemoryBudget) -> Result<()> {
        self.bytes_charge
            .reserve(&mut self.bytes, 4 + size, budget)?;
        // A size read from a `u16`.
        let size = u16::try_from(size).unwrap_or(u16::MAX);
        self.bytes.extend(record.to_le_bytes());
        self.bytes.extend(size.to_le_bytes());
        Ok(())
    }

    /// Ends the Cell whose records start at `start`.
    fn end_cell(&mut self, key: u64, start: usize, budget: &mut MemoryBudget) -> Result<()> {
        let records = start..self.bytes.len();
        self.cells_charge
            .push(&mut self.cells, (key, records), budget)
    }

    /// Before a Cell, turns the Cells in RAM into a run if they are enough.
    fn make_room(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        let used = self.bytes.len() + self.cells.len() * size_of::<(u64, Range<usize>)>();
        if used >= self.room && !self.cells.is_empty() {
            self.end_run(budget)?;
        }
        Ok(())
    }

    /// Sorts the Cells in RAM and writes them as a run, one Cell for each
    /// place.
    fn end_run(&mut self, budget: &mut MemoryBudget) -> Result<()> {
        self.cells
            .sort_unstable_by_key(|(key, records)| order(*key, records.start));
        self.cells.dedup_by_key(|(key, _)| place(*key));
        let mut end = self.ends.last().copied().unwrap_or(0);
        for (key, records) in self.cells.drain(..) {
            let records = &self.bytes[records];
            end += write_head(key, records.len() as u64, &mut self.runs)
                .and_then(|head| self.runs.write_all(records).map(|()| head))
                .map_err(failed)?
                + records.len() as u64;
        }
        self.bytes.clear();
        self.ends_charge.push(&mut self.ends, end, budget)
    }

    /// The records of the Cells in order, one Cell for each place, then an
    /// EOF; the memory goes back to `budget`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if the temporary files cannot be created, written
    /// or read; [`ErrorKind::MemoryBudgetExceeded`] if the list of the runs
    /// does not fit.
    pub(super) fn finish(
        mut self,
        budget: &mut MemoryBudget,
    ) -> Result<Records<BufReader<TempFile>>> {
        self.end_run(budget)?;
        self.bytes = Vec::new();
        self.bytes_charge.clear(budget);
        self.cells = Vec::new();
        self.cells_charge.clear(budget);
        loop {
            let runs = into_file(self.runs)?;
            let last_pass = self.ends.len() <= FAN_IN;
            let mut merged = BufWriter::new(temp_file(&self.temp_dir)?);
            let (mut ends, mut ends_charge) = (Vec::new(), Charge::default());
            let (mut start, mut end) = (0, 0);
            for group in self.ends.chunks(FAN_IN) {
                let mut parts = Vec::with_capacity(group.len());
                for &end in group {
                    parts.push(BufReader::new(Part {
                        file: &runs,
                        left: start..end,
                    }));
                    start = end;
                }
                end += merge(&mut parts, &mut merged, !last_pass).map_err(failed)?;
                ends_charge.push(&mut ends, end, budget)?;
            }
            self.ends_charge.clear(budget);
            if last_pass {
                ends_charge.clear(budget);
                merged
                    .write_all(&u32::from(kind::EOF).to_le_bytes())
                    .map_err(failed)?;
                let mut sorted = into_file(merged)?;
                sorted.seek(SeekFrom::Start(0)).map_err(failed)?;
                return Ok(Records::new(BufReader::new(sorted)));
            }
            (self.runs, self.ends, self.ends_charge) = (merged, ends, ends_charge);
        }
    }
}

/// Merges `runs`, in the order of the file, into `out`: of the Cells at one
/// place only the one that counts, with its head if `heads`. The bytes
/// written.
fn merge(
    runs: &mut [BufReader<Part<'_>>],
    out: &mut BufWriter<TempFile>,
    heads: bool,
) -> io::Result<u64> {
    let mut next = Vec::with_capacity(runs.len());
    for run in &mut *runs {
        next.push(read_head(run)?);
    }
    let (mut last, mut written) = (None, 0);
    while let Some((i, (key, len))) = (next.iter().enumerate())
        .filter_map(|(i, head)| head.map(|head| (i, head)))
        .min_by_key(|(i, (key, _))| order(*key, *i))
    {
        if last == Some(place(key)) {
            copy(&mut runs[i], len, &mut io::sink())?;
        } else {
            if heads {
                written += write_head(key, len, out)?;
            }
            copy(&mut runs[i], len, out)?;
            written += len;
        }
        last = Some(place(key));
        next[i] = read_head(&mut runs[i])?;
    }
    Ok(written)
}

/// Writes the head of a Cell in a run, its key and the length of its
/// records, and returns the size of the head.
fn write_head(key: u64, len: u64, out: &mut impl Write) -> io::Result<u64> {
    out.write_all(&key.to_le_bytes())?;
    out.write_all(&len.to_le_bytes())?;
    Ok(16)
}

/// The head of the next Cell of `run`, `None` at its end.
fn read_head(run: &mut BufReader<Part<'_>>) -> io::Result<Option<(u64, u64)>> {
    if run.buffer().is_empty() && run.get_ref().left.is_empty() {
        return Ok(None);
    }
    let (mut key, mut len) = ([0; 8], [0; 8]);
    run.read_exact(&mut key)?;
    run.read_exact(&mut len)?;
    Ok(Some((u64::from_le_bytes(key), u64::from_le_bytes(len))))
}

/// Copies `len` bytes of `from` to `to`.
fn copy(from: &mut impl Read, len: u64, to: &mut impl Write) -> io::Result<()> {
    if io::copy(&mut from.take(len), to)? < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// A part of a temporary file read by several at once.
struct Part<'a> {
    file: &'a TempFile,
    left: Range<u64>,
}

impl Read for Part<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.left.end - self.left.start;
        let want = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
        let read = self.file.read_at(&mut buf[..want], self.left.start)?;
        self.left.start += read as u64;
        Ok(read)
    }
}

fn into_file(writer: BufWriter<TempFile>) -> Result<TempFile> {
    writer
        .into_inner()
        .map_err(|error| failed(error.into_error()))
}

fn failed(source: io::Error) -> Error {
    Error::io("cannot sort the Cells in a temporary file", source)
}
