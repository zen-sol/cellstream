//! The Sheets that Editing adds to an xls (spec §9.6). Each is the empty
//! substream that the Writer would write, kept in memory and read at a stream
//! position past the file, so that the changes to its Cells, widths and merges
//! go as those of a Sheet of the file; `save` writes it after them.

use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

use super::edit_removed::GoneSheets;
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
    /// After those of the `BoundSheet8` records of the file, and of the new
    /// ones before it.
    pub(super) number: usize,
    /// Where its substream starts for the records of the file.
    pub(super) position: u64,
    bytes: Vec<u8>,
    /// Its `BoundSheet8`, with `position` as `lbPlyPos`.
    pub(super) bound: Record,
}

impl NewSheet {
    /// The Sheet `name` of `options`, with its `number`, at `position`;
    /// `default_width` in pixels is what `options` give with the Normal font of
    /// digits `digit`.
    pub(super) fn new(
        name: &str,
        options: SheetOptions<'_>,
        (default_width, digit): (u16, DigitWidth),
        (number, position): (usize, u64),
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
            number,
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

/// The Sheet that the Workbook opens on.
#[derive(Clone, Copy)]
pub(super) struct Opens {
    /// Its number.
    pub(super) number: usize,
    /// The position of its BOF.
    pub(super) position: u64,
}

/// The new Sheets of a save and the removed ones, and what they change in the
/// records of the file.
#[derive(Default)]
pub(super) struct AddedSheets {
    pub(super) new: Vec<NewSheet>,
    /// The `BoundSheet8` records of the file, after the last of which the new
    /// ones go.
    pub(super) of_file: usize,
    /// The Sheet that the Workbook opens on, if not that of the file.
    pub(super) opens: Option<Opens>,
    pub(super) gone: GoneSheets,
    /// The first visible Sheet, and how many removed ones the first window has
    /// selected.
    pub(super) first: usize,
    pub(super) selected: u16,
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
        if self.new.is_empty() && self.gone.is_empty() {
            return Ok(true);
        }
        match record {
            // [MS-XLS] 2.4.241 RRTabId: an identifier for each new one, and
            // no record beyond 4,112 Sheets.
            kind::RR_TAB_ID => {
                let ids = data.as_chunks::<2>().0.iter();
                let ids: Vec<u16> = ids.map(|&id| u16::from_le_bytes(id)).collect();
                let mut last = ids.iter().copied().max().unwrap_or_default();
                let new = self.new.iter().map(|_| {
                    last = last.saturating_add(1);
                    last
                });
                let ids = ids.into_iter().enumerate();
                let ids = ids.filter(|(number, _)| !self.gone.has(*number));
                let ids = ids.map(|(_, id)| id).chain(new);
                *data = ids.flat_map(u16::to_le_bytes).collect();
                return Ok(data.len() / 2 <= usize::from(MAX_RR_TAB_ID_SHEETS));
            }
            kind::WINDOW1 if data.len() >= 16 => self.window(first_window, data)?,
            // 2.4.271 SupBook of this Workbook: `ctab`.
            kind::SUP_BOOK if get_u16(data, 2) == Some(SELF_REFERENCING) => {
                let of_file = self.of_file - self.gone.among(self.of_file);
                let ctab: u16 = fit(of_file + self.new.len(), "ctab")?;
                data[..2].copy_from_slice(&ctab.to_le_bytes());
            }
            _ => {}
        }
        Ok(true)
    }

    /// Changes the `data` of a [MS-XLS] 2.4.345 `Window1`: `itabCur` at 10,
    /// `itabFirst` at 12 and `ctabSel` at 14.
    fn window(&self, first_window: bool, data: &mut [u8]) -> Result<()> {
        let of_file = |at| get_u16(data, at).map_or(0, usize::from);
        let current = of_file(10);
        // The tab in the place of a removed one, if not past the last.
        let tabs = self.of_file - self.gone.among(self.of_file) + self.new.len();
        let first = of_file(12);
        let first = (first - self.gone.among(first)).min(tabs.saturating_sub(1));
        let opens = self.opens.filter(|_| first_window);
        let current = match opens {
            Some(opens) => opens.number,
            // Past the last Sheet it would now be a new one.
            None if current >= self.of_file => 0,
            None => current,
        };
        let current = self.gone.place(current).or(self.gone.place(self.first));
        let current: u16 = fit(current.unwrap_or_default(), "itabCur")?;
        let selected = get_u16(data, 14).unwrap_or_default();
        let selected = match opens {
            Some(_) => 1,
            None if first_window && self.selected > 0 => {
                selected.saturating_sub(self.selected).max(1)
            }
            None => selected,
        };
        data[10..12].copy_from_slice(&current.to_le_bytes());
        if !self.gone.is_empty() {
            data[12..14].copy_from_slice(&fit::<u16, _>(first, "itabFirst")?.to_le_bytes());
        }
        data[14..16].copy_from_slice(&selected.to_le_bytes());
        Ok(())
    }

    /// Selects the Sheet at `top` in the `data` of its first `Window2` if the
    /// Workbook opens on it, when that is not the Sheet of the file, or else
    /// deselects it: two selected would be a group.
    pub(super) fn select(&self, data: &mut [u8], top: u64) {
        if let Some(opens) = self.opens
            && data.len() >= 2
        {
            let flags = get_u16(data, 0).unwrap_or_default() & !SELECTED;
            let selected = if opens.position == top { SELECTED } else { 0 };
            data[..2].copy_from_slice(&(flags | selected).to_le_bytes());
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
