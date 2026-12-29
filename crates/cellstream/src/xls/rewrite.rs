//! The Workbook stream written again by Editing (spec §9.6): every record is
//! copied as it is, also the ones that cellstream does not know, and the
//! stream positions that some of them hold follow the records that move.
//!
//! The stream is read twice: [`Moves::plan`] finds where each record goes and
//! the new length, which the Compound File wants first, then
//! [`Moves::write`] writes.

use std::io::{self, Read, Seek, Write};

use super::record::kind;
use super::records::{Records, broken};
use crate::error::fit;
use crate::le::get_u32;
use crate::memory::{Charge, MemoryBudget};
use crate::{Error, ErrorKind, Result};

/// Where the records of a Workbook stream go when it is written again.
#[derive(Default)]
pub(super) struct Moves {
    /// From each position of the old stream on, how far the records go.
    shifts: Vec<(u64, i64)>,
    /// The bytes of `shifts` in the Memory Budget.
    charge: Charge,
    /// The length of the new stream.
    len: u64,
}

impl Moves {
    /// Finds where the records of the stream go.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a stream that ends inside a substream;
    /// [`ErrorKind::LimitExceeded`] for a position past the 4 bytes of its
    /// field; [`ErrorKind::MemoryBudgetExceeded`] if the moves do not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn plan<R: Read + Seek>(
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut moves = Self::default();
        let (shifts, charge) = (&mut moves.shifts, &mut moves.charge);
        let nowhere = Self::default();
        let len = nowhere.pass(records, &mut io::sink(), |old, new| {
            let shift = new.cast_signed() - old.cast_signed();
            if shifts.last().map_or(0, |&(_, last)| last) == shift {
                return Ok(());
            }
            charge.push(shifts, (old, shift), budget)
        })?;
        moves.len = len;
        Ok(moves)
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
        out: &mut dyn Write,
    ) -> Result<()> {
        self.pass(records, out, |_, _| Ok(())).map(drop)
    }

    /// Where what is at `position` of the old stream goes. A position that
    /// leads to no record, which other programs write, moves with the record
    /// before it.
    fn of(&self, position: u32) -> Result<u32> {
        let position = u64::from(position);
        let next = self.shifts.partition_point(|&(start, _)| start <= position);
        let shift = next.checked_sub(1).map_or(0, |last| self.shifts[last].1);
        fit(position.saturating_add_signed(shift), "a stream position")
    }

    /// Copies the records to `out` with the moves in their positions, gives
    /// the old and the new position of each to `each`, and returns the length
    /// of the new stream.
    fn pass<R: Read + Seek>(
        &self,
        records: &mut Records<R>,
        out: &mut dyn Write,
        mut each: impl FnMut(u64, u64) -> Result<()>,
    ) -> Result<u64> {
        let failed = |source| Error::io("cannot write the output", source);
        records.seek(0)?;
        // At most the 64 KiB of a record.
        let mut data = Vec::new();
        let (mut old, mut new) = (0_u64, 0_u64);
        // The substreams open now.
        let mut depth = 0_usize;
        loop {
            let record = match records.next() {
                Ok(Some(record))
                    if depth > 0 || (record == kind::BOF && records.record_start() == old) =>
                {
                    record
                }
                Ok(None) if depth > 0 => return Err(broken("a substream has no EOF")),
                Err(error) if depth > 0 || error.kind() != ErrorKind::Corrupt => return Err(error),
                // After the last Sheet many files have zeros, not in whole
                // records.
                _ => break,
            };
            match record {
                kind::BOF => depth += 1,
                kind::EOF => depth -= 1,
                _ => {}
            }
            // [MS-XLS] 2.4.117: a stream in clear has no FilePass.
            let kept = record != kind::FILE_PASS;
            if kept {
                each(old, new)?;
            }
            let mut fragment = record;
            loop {
                data.resize(records.left(), 0);
                records.read(&mut data)?;
                let len = 4 + data.len() as u64;
                old += len;
                if kept {
                    if fragment == record {
                        self.relocate(record, &mut data)?;
                    }
                    let size: u16 = fit(data.len(), "the size of a record")?;
                    let head = [fragment.to_le_bytes(), size.to_le_bytes()];
                    out.write_all(head.as_flattened()).map_err(failed)?;
                    out.write_all(&data).map_err(failed)?;
                    new += len;
                }
                // What follows the last EOF may not be a record.
                if depth == 0 || !records.next_fragment()? {
                    break;
                }
                fragment = kind::CONTINUE;
            }
        }
        each(old, new)?;
        records.seek(old)?;
        data.resize(8 * 1024, 0);
        loop {
            let read = records.read_ahead(&mut data)?;
            if read == 0 {
                return Ok(new);
            }
            out.write_all(&data[..read]).map_err(failed)?;
            new += read as u64;
        }
    }

    /// Moves the stream positions in the `data` of a `record`, the only ones
    /// of [MS-XLS]: a `DBCell` counts from itself, back over its own rows.
    fn relocate(&self, record: u16, data: &mut [u8]) -> Result<()> {
        let (first, step) = match record {
            // 2.4.28: `lbPlyPos`, alone.
            kind::BOUND_SHEET8 => (0, usize::MAX),
            // 2.4.144: `ibXF`, then `rgibRw`.
            kind::INDEX => (12, 4),
            // 2.4.107: the `ib` of each ISSTInf, 2.5.167.
            kind::EXT_SST => (2, 8),
            _ => return Ok(()),
        };
        for at in (first..data.len()).step_by(step) {
            if let Some(position) = get_u32(data, at) {
                data[at..at + 4].copy_from_slice(&self.of(position)?.to_le_bytes());
            }
        }
        Ok(())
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
        let moves = Moves::plan(records, &mut budget())?;
        let mut out = Vec::new();
        moves.write(records, &mut out)?;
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
