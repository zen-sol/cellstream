//! The Sheets that Editing adds to an xls (spec §9.6). Each is the empty
//! substream that the Writer would write, kept in memory and read at a stream
//! position past the file, so that the changes to its Cells, widths and merges
//! go as those of a Sheet of the file; `save` writes it after them.

use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

use super::link_table::SELF_REFERENCING;
use super::record::{Record, kind};
use super::records::Records;
use super::sheet::Sheet;
use super::{MAX_RR_TAB_ID_SHEETS, bound_sheet};
use crate::columns::DigitWidth;
use crate::error::fit;
use crate::le::get_u16;
use crate::memory::MemoryBudget;
use crate::{Error, Result, SheetOptions};

/// [MS-XLS] 2.4.346 `Window2`: `fSelected` and `fPaged`.
const SELECTED: u16 = 0x0600;

/// A new Sheet.
pub(super) struct NewSheet {
    /// Where its substream starts for the records of the file.
    pub(super) position: u64,
    bytes: Vec<u8>,
    /// Its `BoundSheet8`, with `position` as `lbPlyPos`.
    pub(super) bound: Record,
}

impl NewSheet {
    /// The Sheet `name` of `options`, at `position`; `default_width` in
    /// pixels is what `options` give with the Normal font of digits `digit`.
    pub(super) fn new(
        name: &str,
        options: SheetOptions<'_>,
        (default_width, digit): (u16, DigitWidth),
        position: u64,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut sheet = Sheet::new(name.into(), options.column_widths, default_width, digit)?;
        sheet.visibility = options.visibility;
        sheet.frozen_panes = options.frozen_panes;
        sheet.page_orientation = options.page_orientation;
        // Without rows, only what follows the cell table.
        let mut tail = Vec::new();
        let summary = sheet.close(&mut tail, budget)?;
        let mut bytes = Vec::new();
        let head = summary.head(position)?;
        for record in head.iter().chain(&summary.window(options.active)) {
            record.write_to(&mut bytes).map_err(written)?;
        }
        bytes.extend(tail);
        let bound = bound_sheet(position, &summary)?;
        budget.reserve(bytes.len() + bound.data.len())?;
        Ok(Self {
            position,
            bytes,
            bound,
        })
    }

    /// Takes another name, as the `BoundSheet8` holds it after its first 6
    /// bytes.
    pub(super) fn rename(&mut self, name: &[u8]) {
        self.bound.data.truncate(6);
        self.bound.data.extend(name);
    }

    /// The position after it.
    pub(super) fn end(&self) -> u64 {
        self.position + self.bytes.len() as u64
    }

    /// The records of its substream, before the first.
    pub(super) fn records(&self) -> Result<Records<Above<'_>>> {
        let mut records = Records::new(Above {
            bytes: Cursor::new(&self.bytes),
            base: self.position,
        });
        records.seek(self.position)?;
        Ok(records)
    }
}

fn written(source: io::Error) -> Error {
    Error::io("cannot buffer a new Sheet", source)
}

/// Bytes read as a stream that has them from `base` on.
pub(super) struct Above<'a> {
    bytes: Cursor<&'a [u8]>,
    base: u64,
}

impl Read for Above<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.bytes.read(buffer)
    }
}

impl Seek for Above<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(position) => SeekFrom::Start(position.saturating_sub(self.base)),
            other => other,
        };
        Ok(self.base + self.bytes.seek(to)?)
    }
}

/// The new Sheets of a save, and what they change in the records of the file.
#[derive(Default)]
pub(super) struct AddedSheets {
    pub(super) new: Vec<NewSheet>,
    /// The `BoundSheet8` records of the file, after the last of which the new
    /// ones go.
    pub(super) of_file: usize,
    /// The index of the new Sheet that the Workbook opens on, if one does.
    pub(super) active: Option<usize>,
}

impl AddedSheets {
    /// Changes the `data` of a record of the Globals Substream, the first
    /// `Window1` with `first_window`; `false` if the record goes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`](crate::ErrorKind) for more Sheets than a
    /// field holds.
    pub(super) fn globals(
        &self,
        record: u16,
        first_window: bool,
        data: &mut Vec<u8>,
    ) -> Result<bool> {
        if self.new.is_empty() {
            return Ok(true);
        }
        match record {
            // [MS-XLS] 2.4.241 RRTabId: an identifier for each new one, and
            // no record beyond 4,112 Sheets.
            kind::RR_TAB_ID => {
                let ids = data.as_chunks::<2>().0.iter();
                let ids = ids.map(|&id| u16::from_le_bytes(id));
                let mut last = ids.max().unwrap_or_default();
                for _ in &self.new {
                    last = last.saturating_add(1);
                    data.extend(last.to_le_bytes());
                }
                return Ok(data.len() / 2 <= usize::from(MAX_RR_TAB_ID_SHEETS));
            }
            // 2.4.345 Window1: `itabCur` at 10 and `ctabSel` at 14.
            kind::WINDOW1 if first_window && data.len() >= 16 => {
                if let Some(active) = self.active {
                    let active: u16 = fit(active, "itabCur")?;
                    data[10..12].copy_from_slice(&active.to_le_bytes());
                    data[14..16].copy_from_slice(&1_u16.to_le_bytes());
                } else if get_u16(data, 10).is_some_and(|at| usize::from(at) >= self.of_file) {
                    // Past the last Sheet it would now be a new one.
                    data[10..12].fill(0);
                }
            }
            // 2.4.271 SupBook of this Workbook: `ctab`.
            kind::SUP_BOOK if get_u16(data, 2) == Some(SELF_REFERENCING) => {
                let ctab: u16 = fit(self.of_file + self.new.len(), "ctab")?;
                data[..2].copy_from_slice(&ctab.to_le_bytes());
            }
            _ => {}
        }
        Ok(true)
    }

    /// Deselects a Sheet of the file in the `data` of its first `Window2`,
    /// when the Workbook opens on a new one: two selected would be a group.
    pub(super) fn deselect(&self, data: &mut [u8]) {
        if self.active.is_some() && data.len() >= 2 {
            let flags = get_u16(data, 0).unwrap_or_default() & !SELECTED;
            data[..2].copy_from_slice(&flags.to_le_bytes());
        }
    }

    /// Writes the new `BoundSheet8` records, each as `relocate` moves it, and
    /// returns their length.
    pub(super) fn bounds(&self, relocate: impl Fn(&mut [u8]), out: &mut dyn Write) -> Result<u64> {
        let mut len = 0;
        for sheet in &self.new {
            let mut bound = sheet.bound.clone();
            relocate(&mut bound.data);
            bound.write_to(out).map_err(written)?;
            len += bound.len();
        }
        Ok(len)
    }
}
