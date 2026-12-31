//! The Workbook stream written again by Editing (spec §9.6): every record is
//! copied as it is, also the ones that cellstream does not know, but for those
//! of the changed Cells ([`edit_cells`](super::edit_cells)), and the stream
//! positions that some records hold follow the records that move.
//!
//! The stream is read twice: [`Moves::plan`] finds where each record goes and
//! the new length, which the Compound File wants first, then
//! [`Moves::write`] writes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Read, Seek, Write};

use super::edit_cells::{Output, SheetEdit, SheetPass, check_formats};
use super::edit_names::{NewNames, pieces};
use super::edit_removed::{Met, Removal};
use super::edit_sheets::AddedSheets;
use super::edit_strings::StringsEdit;
use super::edit_styles::NewStyles;
use super::record::{Record, kind};
use super::records::{Records, broken};
use crate::error::fit;
use crate::le::get_u32;
use crate::memory::{Charge, MemoryBudget};
use crate::{Error, ErrorKind, Result};

/// The changed Sheets by the stream position of their BOF.
pub(super) type Edits = BTreeMap<u64, SheetEdit>;

/// The changes to a Workbook; without any the stream is only copied.
#[derive(Default)]
pub(super) struct Changes {
    pub(super) edits: Edits,
    /// The new Strings, if any, and those that may go.
    pub(super) strings: Option<StringsEdit>,
    /// The Styles, if there are `edits`; the row that they are at changes
    /// while the stream is read.
    pub(super) styles: Option<RefCell<NewStyles>>,
    /// A Value or a Formula changes: the calculation becomes automatic and
    /// the next program recalculates (spec §9.6).
    pub(super) recalculate: bool,
    /// The `ExternSheet` for the new Formulas, after a new `SupBook`, and the
    /// position in the Globals Substream where it goes, in place of the one
    /// of the file.
    pub(super) links: Option<(u64, Vec<Record>)>,
    /// The new Sheets, which go after those of the file.
    pub(super) sheets: AddedSheets,
    /// The Sheets with a new name, or removed, if any.
    pub(super) names: Option<NewNames>,
    /// What goes with the removed Sheets of the file, if any.
    pub(super) removal: Option<Removal>,
}

impl Changes {
    /// Whether the records are those of the file.
    pub(super) fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.names.is_none()
    }
}

/// Where the writing of the stream is, across the file and the new Sheets.
#[derive(Default)]
struct At {
    old: u64,
    new: u64,
    /// The position of the BOF of the substream open at the top, and whether
    /// it is a macro sheet, which is copied as it is (spec §9.6).
    top: u64,
    macros: bool,
    /// The record data, at most the 64 KiB of one.
    data: Vec<u8>,
    db_cells: BTreeMap<u64, Vec<u32>>,
    /// The `ib` of the new `ExtSST`.
    infos: Vec<(u32, u16)>,
    /// The `BoundSheet8` and `Window1` records of the file seen so far, and
    /// whether the substream has had its `Window2`.
    bounds: usize,
    windows: usize,
    window_seen: bool,
    met: Met,
}

/// Spec §9.6: `RecalcId` ([MS-XLS] 2.4.215) with `dwBuild` 0, and `CalcMode`
/// (2.4.34) of each Sheet automatic.
fn recalculate(record: u16, data: &mut [u8]) {
    match record {
        kind::RECALC_ID if data.len() >= 8 => data[4..8].fill(0),
        kind::CALC_MODE if data.len() >= 2 => data[..2].copy_from_slice(&1_u16.to_le_bytes()),
        _ => {}
    }
}

/// Where the records of a Workbook stream go when it is written again.
#[derive(Default)]
pub(super) struct Moves {
    changes: Changes,
    /// The new positions of the `DBCell` records of each changed Sheet.
    db_cells: BTreeMap<u64, Vec<u32>>,
    /// From each position of the old stream on, how far the records go.
    shifts: Vec<(u64, i64)>,
    /// The length of the new stream.
    len: u64,
}

impl Moves {
    /// Finds where the records of the stream go.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a stream that ends inside a substream;
    /// [`ErrorKind::LimitExceeded`] for a `DBCell` past the 4 bytes of its
    /// position; [`ErrorKind::MemoryBudgetExceeded`] if the moves do not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn plan<R: Read + Seek>(
        records: &mut Records<R>,
        changes: Changes,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        // Where nothing has moved yet: the lengths are those of the end.
        let mut nowhere = Self {
            changes,
            ..Self::default()
        };
        let (mut shifts, mut charge) = (Vec::new(), Charge::default());
        // A text goes only once every Cell is seen: the table comes before the
        // Sheets, so they are read once more.
        let strings = nowhere.changes.strings.as_ref();
        if strings.is_some_and(StringsEdit::may_empty) {
            let mut end = 0;
            nowhere.pass(records, budget, &mut io::sink(), |old, _, _| {
                end = old;
                Ok(())
            })?;
            if let Some(strings) = &mut nowhere.changes.strings {
                strings.empty(records, end, &mut charge, budget)?;
            }
        }
        let sink = &mut io::sink();
        let (len, db_cells) = nowhere.pass(records, budget, sink, |old, new, budget| {
            let shift = new.cast_signed() - old.cast_signed();
            if shifts.last().map_or(0, |&(_, last)| last) == shift {
                return Ok(());
            }
            charge.push(&mut shifts, (old, shift), budget)
        })?;
        Ok(Self {
            db_cells,
            shifts,
            len,
            ..nowhere
        })
    }

    /// The length of the new stream.
    pub(super) fn len(&self) -> u64 {
        self.len
    }

    /// Writes the new stream to `out`.
    ///
    /// # Errors
    ///
    /// Those of [`plan`](Self::plan), and [`ErrorKind::Io`] if writing fails.
    pub(super) fn write<R: Read + Seek>(
        &self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
        out: &mut dyn Write,
    ) -> Result<()> {
        self.pass(records, budget, out, |_, _, _| Ok(())).map(drop)
    }

    /// Where what is at `position` of the old stream goes. A position that
    /// leads to no record, which other programs write, moves with the record
    /// before it; one that its field cannot then hold, far past the stream,
    /// stays.
    fn of(&self, position: u32) -> u32 {
        let old = u64::from(position);
        let next = self.shifts.partition_point(|&(start, _)| start <= old);
        let shift = next.checked_sub(1).map_or(0, |last| self.shifts[last].1);
        u32::try_from(old.saturating_add_signed(shift)).unwrap_or(position)
    }

    /// Copies the records to `out` with the changes and the moves in their
    /// positions, gives the old and the new position of each that stays to
    /// `each`, and returns the length of the new stream and the positions of
    /// the `DBCell` records of each changed Sheet.
    fn pass<R: Read + Seek>(
        &self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
        out: &mut dyn Write,
        mut each: impl FnMut(u64, u64, &mut MemoryBudget) -> Result<()>,
    ) -> Result<(u64, BTreeMap<u64, Vec<u32>>)> {
        let failed = |source| Error::io("cannot write the output", source);
        let mut at = At::default();
        records.seek(0)?;
        self.substreams(records, &mut at, budget, out, &mut each)?;
        let end_of_file = at.old;
        for sheet in &self.changes.sheets.new {
            at.old = sheet.position;
            let mut records = sheet.records()?;
            self.substreams(&mut records, &mut at, budget, out, &mut each)?;
        }
        // A position that is not of a Sheet would lose its changes.
        if at.db_cells.len() != self.changes.edits.len() {
            return Err(broken("a Sheet is inside another substream"));
        }
        let At {
            old,
            mut new,
            mut data,
            db_cells,
            ..
        } = at;
        each(old, new, budget)?;
        records.seek(end_of_file)?;
        data.resize(8 * 1024, 0);
        loop {
            let read = records.read_ahead(&mut data)?;
            if read == 0 {
                return Ok((new, db_cells));
            }
            out.write_all(&data[..read]).map_err(failed)?;
            new += read as u64;
        }
    }

    /// Copies the substreams of `records` from `at` on, as [`pass`](Self::pass)
    /// does: those of the file, or that of a new Sheet.
    #[expect(
        clippy::too_many_lines,
        reason = "one loop over the records, with what each takes"
    )]
    fn substreams<R: Read + Seek>(
        &self,
        records: &mut Records<R>,
        at: &mut At,
        budget: &mut MemoryBudget,
        out: &mut dyn Write,
        each: &mut dyn FnMut(u64, u64, &mut MemoryBudget) -> Result<()>,
    ) -> Result<()> {
        let failed = |source| Error::io("cannot write the output", source);
        let Changes {
            edits,
            strings,
            styles,
            recalculate: recalculates,
            links,
            sheets,
            names,
            removal,
        } = &self.changes;
        let mut styles = styles.as_ref().map(RefCell::borrow_mut);
        // The substreams open now.
        let mut depth = 0_usize;
        // The changed Sheet being read, and the position of its BOF.
        let mut sheet: Option<(u64, SheetPass<'_>)> = None;
        loop {
            let record = match records.next() {
                Ok(Some(record))
                    if depth > 0 || (record == kind::BOF && records.record_start() == at.old) =>
                {
                    record
                }
                Ok(None) if depth > 0 => return Err(broken("a substream has no EOF")),
                Err(error) if depth > 0 || error.kind() != ErrorKind::Corrupt => return Err(error),
                // After the last Sheet many files have zeros, not in whole
                // records.
                _ => break,
            };
            let outer = depth;
            match record {
                kind::BOF => depth += 1,
                kind::EOF => depth -= 1,
                _ => {}
            }
            if outer == 0
                && let Some(edit) = edits.get(&at.old)
            {
                let index = self.db_cells.get(&at.old).map_or(&[][..], Vec::as_slice);
                sheet = Some((at.old, SheetPass::new(edit, index)));
            }
            if outer == 0 {
                at.top = at.old;
                at.window_seen = false;
            }
            if removal
                .as_ref()
                .is_some_and(|gone| gone.has_substream(at.top))
            {
                Self::skip(records, record, at, strings.as_ref(), depth == 0)?;
                continue;
            }
            // The Globals Substream is the first one.
            let strings = strings.as_ref().filter(|_| outer > 0);
            let in_globals = at.top == 0 && outer == 1;
            let globals = strings.filter(|_| in_globals);
            if in_globals && let Some(styles) = &styles {
                at.new += styles.before(at.old, out)?;
            }
            let links = links.as_ref().filter(|_| in_globals && outer > 0);
            if let Some((here, records)) = links
                && *here == at.old
            {
                for record in records {
                    record.write_to(out).map_err(failed)?;
                    at.new += record.len();
                }
            }
            if let Some(strings) = globals {
                at.new += strings.before(at.old, at.new, &mut at.infos, out)?;
            }
            // [MS-XLS] 2.4.117: a stream in clear has no FilePass. An `ExtSST`
            // is written again after new Strings, an `ExternSheet` with new
            // entries.
            let goes = removal
                .as_ref()
                .is_some_and(|removal| in_globals && removal.goes(record, &mut at.met, at.bounds));
            let mut kept = !goes
                && record != kind::FILE_PASS
                && (record != kind::EXT_SST || globals.is_none())
                && (record != kind::EXTERN_SHEET || links.is_none());
            // The first of each Sheet of the file, in the first window.
            let window = record == kind::WINDOW2 && outer == 1 && at.top > 0;
            let first_window2 = window && !std::mem::replace(&mut at.window_seen, true);
            let mut fragment = record;
            loop {
                at.data.resize(records.left(), 0);
                records.read(&mut at.data)?;
                let len = 4 + at.data.len() as u64;
                let mut replaced = None;
                if let Some(strings) = globals
                    && record == kind::SST
                {
                    let place = (at.old, at.new);
                    replaced = strings.fragment(&mut at.data, place, &mut at.infos, out)?;
                }
                if fragment == record {
                    if kept {
                        self.relocate(record, &mut at.data);
                    }
                    if let Some(names) = names
                        && !goes
                    {
                        let place = (at.top, at.bounds);
                        kept &= names.record(record, &mut at.data, place)?;
                    }
                    // [MS-XLS] 2.4.21 BOF `dt`: 0x0040 for a macro sheet.
                    if outer == 0 {
                        at.macros = at.data.get(2..4) == Some(&[0x40, 0]);
                    }
                    if *recalculates && outer > 0 && !at.macros {
                        recalculate(record, &mut at.data);
                    }
                    if in_globals {
                        let first = record == kind::WINDOW1 && at.windows == 0;
                        kept = kept && sheets.globals(record, first, &mut at.data)?;
                        at.windows += usize::from(record == kind::WINDOW1);
                    }
                    if first_window2 {
                        sheets.select(&mut at.data, at.top);
                    }
                    if let Some(styles) = &mut styles
                        && outer > 0
                    {
                        if in_globals {
                            kept = kept && styles.change(record, at.old, &mut at.data);
                        } else if at.top > 0 && kept {
                            styles.move_chart_fonts(record, &mut at.data);
                        }
                        if at.top > 0 && outer == 1 {
                            let cells = sheet.is_none();
                            check_formats((record, &at.data), cells, styles, at.top)?;
                        }
                        if outer == 1
                            && let Some((_, sheet)) = &mut sheet
                        {
                            let mut output = Output {
                                styles,
                                budget: &mut *budget,
                                out: &mut *out,
                            };
                            let place = (at.old, at.new);
                            let (before, stays) =
                                sheet.record(record, &mut at.data, place, &mut output)?;
                            at.new += before;
                            kept = stays;
                        }
                    }
                    if let Some(removal) = removal
                        && kept
                        && outer > 0
                    {
                        removal.change(record, &mut at.data, at.top)?;
                    }
                    if kept {
                        each(at.old, at.new, budget)?;
                    }
                    if let Some(strings) = strings
                        && record == kind::LABEL_SST
                    {
                        strings.label(&at.data, kept, at.top)?;
                    }
                }
                let drawing = names.as_ref().and_then(|names| names.drawing(at.old));
                let removal = removal.as_ref().filter(|_| in_globals);
                let kept =
                    kept && removal.is_none_or(|gone| gone.change_fragment(at.old, &mut at.data));
                at.old += len;
                if let Some(written) = replaced {
                    at.new += written;
                } else if let Some(drawing) = drawing {
                    // [MS-XLS] 2.1.4: what grows past a record goes on.
                    let kinds = std::iter::once(fragment).chain(std::iter::repeat(kind::CONTINUE));
                    for (kind, data) in kinds.zip(pieces(drawing)) {
                        let record = Record::new(kind).bytes(data);
                        record.write_to(out).map_err(failed)?;
                        at.new += record.len();
                    }
                } else if kept {
                    let size: u16 = fit(at.data.len(), "the size of a record")?;
                    let head = [fragment.to_le_bytes(), size.to_le_bytes()];
                    out.write_all(head.as_flattened()).map_err(failed)?;
                    out.write_all(&at.data).map_err(failed)?;
                    at.new += 4 + at.data.len() as u64;
                }
                // What follows the last EOF may not be a record.
                if depth == 0 || !records.next_fragment()? {
                    break;
                }
                fragment = kind::CONTINUE;
            }
            if in_globals && record == kind::BOUND_SHEET8 {
                at.bounds += 1;
                if at.bounds == sheets.of_file {
                    let relocate = |data: &mut [u8]| self.relocate(kind::BOUND_SHEET8, data);
                    at.new += sheets.bounds(relocate, out)?;
                }
            }
            if depth == 0
                && let Some((position, sheet)) = sheet.take()
            {
                at.db_cells.insert(position, sheet.db_cells);
            }
        }
        Ok(())
    }

    /// Leaves out the `record` of a removed Sheet, the `last` one or not, whose
    /// texts `strings` sees go.
    fn skip<R: Read + Seek>(
        records: &mut Records<R>,
        record: u16,
        at: &mut At,
        strings: Option<&StringsEdit>,
        last: bool,
    ) -> Result<()> {
        at.data.resize(records.left(), 0);
        records.read(&mut at.data)?;
        at.old += 4 + at.data.len() as u64;
        if let Some(strings) = strings
            && record == kind::LABEL_SST
        {
            strings.label(&at.data, false, at.top)?;
        }
        // What follows the last EOF may not be a record.
        while !last && records.next_fragment()? {
            at.old += 4 + records.left() as u64;
        }
        Ok(())
    }

    /// Moves the stream positions in the `data` of a `record`, the only ones
    /// of [MS-XLS]: a `DBCell` counts from itself, back over its own rows.
    fn relocate(&self, record: u16, data: &mut [u8]) {
        let (first, step) = match record {
            // 2.4.28: `lbPlyPos`, alone.
            kind::BOUND_SHEET8 => (0, usize::MAX),
            // 2.4.144: `ibXF`, then `rgibRw`.
            kind::INDEX => (12, 4),
            // 2.4.107: the `ib` of each ISSTInf, 2.5.167.
            kind::EXT_SST => (2, 8),
            _ => return,
        };
        for at in (first..data.len()).step_by(step) {
            if let Some(position) = get_u32(data, at) {
                data[at..at + 4].copy_from_slice(&self.of(position).to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Cursor;

    use super::*;
    use crate::cfb::{Stream, write_container};
    use crate::memory::budget;
    use crate::reader::fixture;
    use crate::xls::container::open_workbook_stream;
    use crate::xls::test_records::split_records;
    use crate::{ReadOptions, xls};

    fn rewritten<R: Read + Seek>(records: &mut Records<R>) -> Result<Vec<u8>> {
        let moves = Moves::plan(records, Changes::default(), &mut budget())?;
        let mut out = Vec::new();
        moves.write(records, &mut budget(), &mut out)?;
        assert_eq!(moves.len(), out.len() as u64);
        Ok(out)
    }

    fn rewrite(stream: &[u8]) -> Result<Vec<u8>> {
        rewritten(&mut Records::new(Cursor::new(stream)))
    }

    /// The Workbook stream of an xls.
    fn workbook(file: File) -> Vec<u8> {
        let mut file = ::cfb::CompoundFile::open(file).unwrap();
        let mut stream = Vec::new();
        file.open_stream("/Workbook")
            .unwrap()
            .read_to_end(&mut stream)
            .unwrap();
        stream
    }

    /// The bytes of `stream` with a `FilePass` of 20 bytes after the BOF, and
    /// every position after it moved, as the program that wrote it would.
    fn with_file_pass(stream: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (at, kind, mut data) in split_records(stream) {
            let positions: Vec<usize> = match kind {
                kind::BOUND_SHEET8 => vec![0],
                kind::INDEX => (12..data.len()).step_by(4).collect(),
                kind::EXT_SST => (2..data.len()).step_by(8).collect(),
                _ => vec![],
            };
            for field in positions {
                let position = u32::from_le_bytes(data[field..field + 4].try_into().unwrap());
                data[field..field + 4].copy_from_slice(&(position + 24).to_le_bytes());
            }
            out.extend(kind.to_le_bytes());
            out.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            out.extend(data);
            if at == 0 {
                out.extend([0x2F, 0, 20, 0]);
                out.extend([9; 20]);
            }
        }
        out
    }

    // Spec §9.6: what Excel wrote, with a record that goes, comes back byte
    // for byte: the positions of [MS-XLS] 2.4.28 BoundSheet8, 2.4.144 Index
    // and 2.4.107 ExtSST are those of Excel, also with charts in the Sheets,
    // Continue records and many row blocks.
    #[test]
    fn the_positions_follow_the_records_that_move() {
        for name in [
            "excel-02-values.xls",
            "excel-07-sst-continue.xls",
            "excel-12-formulas.xls",
            "sheet-kinds.xls",
            "unread-contents.xls",
            "whole-grid.xls",
        ] {
            let stream = workbook(fixture(name));
            let moved = with_file_pass(&stream);
            assert_eq!(moved.len(), stream.len() + 24);
            // Not printed whole: the streams are long.
            assert!(rewrite(&moved).unwrap() == stream, "{name}");
            assert!(rewrite(&stream).unwrap() == stream, "{name}");
        }
    }

    // Many files have zeros after the last Sheet; the positions past the
    // stream, which other programs write, are no error.
    #[test]
    fn what_follows_the_last_sheet_is_copied() {
        let stream = workbook(fixture("excel-02-values.xls"));
        for tail in [&[0; 7][..], &[0x3C, 0, 0, 0], &[0; 9000], &[0x0A, 0]] {
            let long = [&stream[..], tail].concat();
            assert!(rewrite(&long).unwrap() == long, "{}", tail.len());
        }
        let cut = &stream[..stream.len() - 6];
        assert_eq!(rewrite(cut).unwrap_err().kind(), ErrorKind::Corrupt);
    }

    // [MS-XLS] 2.2.10: an xls encrypted by Excel, written in clear.
    #[test]
    fn an_encrypted_stream_comes_out_in_clear() {
        let mut memory = budget();
        let file = || fixture("protection-encrypted.xls");
        let mut stream = open_workbook_stream(file(), &mut memory).unwrap();
        while stream.records.next().unwrap() != Some(kind::FILE_PASS) {}
        stream.decrypt(Some("cellstream"), &mut memory).unwrap();
        let clear = rewritten(&mut stream.records).unwrap();
        assert!(split_records(&clear).iter().all(|r| r.1 != kind::FILE_PASS));

        let mut saved = Vec::new();
        let write = |out: &mut dyn Write| out.write_all(&clear).map_err(|e| Error::io("w", e));
        let stream = Stream::new("Workbook", clear.len() as u64, write);
        write_container(&mut saved, vec![stream]).unwrap();
        let expected = cells(file(), ReadOptions::default().password("cellstream"));
        assert_ne!(expected.len(), 0);
        assert_eq!(cells(Cursor::new(saved), ReadOptions::default()), expected);
    }

    /// The Cells of the first Sheet of an xls.
    fn cells(file: impl Read + Seek, options: ReadOptions) -> Vec<String> {
        let mut reader = xls::Reader::open(file, options).unwrap();
        reader.select_sheet(0).unwrap();
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            cells.extend(row.cells().map(|(_, cell)| format!("{:?}", cell.value())));
        }
        cells
    }
}
