//! The Strings of an edited xls (spec §9.6): the new ones go after those of the
//! Shared Strings Table ([MS-XLS] 2.4.265 `SST`, 2.4.58 `Continue`), which
//! stays as it is, and `ExtSST` (2.4.107) is written again. The new Fonts of
//! the runs go after those of the file (2.4.122), and what a chart counts
//! past them follows.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};

use super::record::{MAX_DATA, Record, kind};
use super::records::{Records, broken};
use super::sst::{MAX_UNIQUE, Packer, SharedStrings, bucket_of, ext_sst, format_runs};
use super::strings::xl_unicode_rich_extended_string;
use super::styles::{MAX_FONTS, Styles};
use super::stylesheet::{RunFonts, read_palette};
use crate::color::DEFAULT_PALETTE;
use crate::error::fit;
use crate::le::{get_u32, u16_at};
use crate::memory::{Charge, MemoryBudget};
use crate::rich_text::PackedRuns;
use crate::temp::TempFile;
use crate::xlsx::edit_strings::Text;
use crate::{Color, Error, ErrorKind, Font, Location, Result};

/// [MS-XLS] 2.3: the records of a chart whose `FontIndex` counts, past the
/// Fonts of the Globals, those of the chart.
const FRT_FONT_LIST: u16 = 0x085A;
const FONT_X: u16 = 0x1026;
const FBI: u16 = 0x1060;
const FBI2: u16 = 0x1068;

/// What Editing needs of the Globals Substream to add Strings.
pub(super) struct Globals {
    /// The position of the `SST` record.
    sst: Option<u64>,
    /// The position of the `ExtSST` record, of the last Font record and of the
    /// EOF.
    ext_sst: Option<u64>,
    after_fonts: Option<u64>,
    eof: u64,
    /// The data of each Font record.
    fonts: Vec<Vec<u8>>,
    /// The `ifnt` of each XF record.
    xf_fonts: Vec<u16>,
    palette: [Color; DEFAULT_PALETTE.len()],
}

/// Reads the Globals Substream, at the start of the stream.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] without its EOF;
/// [`ErrorKind::MemoryBudgetExceeded`] if the Fonts do not fit;
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn read_globals<R: Read + Seek>(
    records: &mut Records<R>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Globals> {
    records.seek(0)?;
    let mut globals = Globals {
        sst: None,
        ext_sst: None,
        after_fonts: None,
        eof: 0,
        fonts: Vec::new(),
        xf_fonts: Vec::new(),
        palette: DEFAULT_PALETTE.map(|(r, g, b)| Color::rgb(r, g, b)),
    };
    loop {
        let record = records
            .next()?
            .ok_or_else(|| broken("the Globals Substream has no EOF"))?;
        let at = records.record_start();
        match record {
            kind::EOF => {
                globals.eof = at;
                return Ok(globals);
            }
            kind::SST => globals.sst = Some(at),
            kind::EXT_SST => globals.ext_sst = Some(at),
            kind::PALETTE => read_palette(records, &mut globals.palette)?,
            kind::FONT => {
                globals.after_fonts = Some(at + 4 + records.left() as u64);
                let mut data = vec![0; records.left()];
                records.read(&mut data)?;
                charge.add(budget, data.len())?;
                charge.push(&mut globals.fonts, data, budget)?;
            }
            kind::XF if records.left() >= 2 => {
                let mut ifnt = [0; 2];
                records.read(&mut ifnt)?;
                charge.push(&mut globals.xf_fonts, u16::from_le_bytes(ifnt), budget)?;
            }
            _ => {}
        }
    }
}

/// The Shared Strings Table of the file.
#[derive(Default)]
pub(super) struct Table {
    /// Its entries, as the Reader counts them.
    pub(super) count: u32,
    /// The record where the last one ends, and the data of it up to there.
    end: (u64, usize),
    /// The position of the record after it.
    after: u64,
    /// Where each entry that starts a portion is, from the `SST` record, and
    /// its `cbOffset`.
    portions: Vec<(u64, u64)>,
}

/// Reads the table, keeping the place of each `dsst`th entry.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a table that cannot be read;
/// [`ErrorKind::MemoryBudgetExceeded`] if a string does not fit;
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn scan<R: Read + Seek>(
    records: &mut Records<R>,
    globals: &Globals,
    dsst: Option<u32>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Table> {
    let Some(sst) = globals.sst else {
        return Ok(Table::default());
    };
    records.seek(sst)?;
    if records.next()? != Some(kind::SST) {
        return Err(broken("the Shared Strings Table moved"));
    }
    let mut counts = [0; 8];
    records.read(&mut counts)?;
    let mut table = Table {
        end: (sst, counts.len()),
        ..Table::default()
    };
    let fonts = RunFonts::default();
    let mut runs = PackedRuns::default();
    while records.left() > 0 || records.next_fragment()? {
        if records.left() == 0 {
            continue;
        }
        if dsst.is_some_and(|dsst| table.count.is_multiple_of(dsst)) {
            let at = records.position();
            let portion = (at - sst, at - records.fragment_start());
            charge.push(&mut table.portions, portion, budget)?;
        }
        let text = xl_unicode_rich_extended_string(records, &fonts, &mut runs, budget);
        text?;
        table.count = table.count.saturating_add(1);
        let fragment = records.fragment_start();
        let used = records.position() - fragment - 4;
        table.end = (fragment, fit(used, "the end of the SST")?);
    }
    runs.release(budget);
    while records.next_fragment()? {}
    table.after = match records.next()? {
        Some(_) => records.record_start(),
        None => return Err(broken("the Globals Substream has no EOF")),
    };
    Ok(table)
}

/// The new Strings of a save, and the Fonts of their runs.
pub(super) struct NewStrings {
    strings: SharedStrings,
    /// The entries of the table of the file.
    existing: u32,
    styles: Styles,
    /// The Font records to add.
    fonts: Vec<Record>,
}

impl NewStrings {
    /// For a save that adds Strings, kept in `file`, to a table of `existing`
    /// entries, in a Workbook with the Normal font `normal`.
    pub(super) fn new(file: TempFile, existing: u32, globals: &Globals, normal: &Font) -> Self {
        // A Normal font that xls cannot write gives only the defaults, which
        // the Font of every Cell covers.
        let mut styles = Styles::new()
            .with_normal(normal)
            .unwrap_or_else(|_| Styles::new());
        styles.set_palette(&globals.palette);
        Self {
            strings: SharedStrings::new(file),
            existing,
            styles,
            fonts: Vec::new(),
        }
    }

    /// The index of `text` in a Cell with the XF `xf`, whose whole Font is
    /// `cell`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a table or Fonts past what xls holds;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the new Fonts do not fit;
    /// [`ErrorKind::Io`] if the temporary file fails.
    pub(super) fn index(
        &mut self,
        text: &Text,
        (xf, cell): (u16, &Font),
        globals: &Globals,
        budget: &mut MemoryBudget,
    ) -> Result<u32> {
        let index = match text {
            Text::Plain(text) => self.strings.add(text, &[], budget)?,
            Text::Rich(rich) => {
                let (styles, fonts) = (&self.styles, &mut self.fonts);
                let runs = format_runs(rich, |font| {
                    // The Cell's own Font is that of its XF.
                    if font.is_none()
                        && let Some(&ifnt) = globals.xf_fonts.get(usize::from(xf))
                    {
                        return Ok(ifnt);
                    }
                    let font = font.map_or_else(|| cell.clone(), |font| font.over(cell));
                    let record = styles.run_record(&font)?;
                    let found = globals.fonts.iter().position(|data| *data == record.data);
                    let at = found.or_else(|| {
                        let new = fonts.iter().position(|new| *new == record);
                        new.map(|at| globals.fonts.len() + at)
                    });
                    let at = if let Some(at) = at {
                        at
                    } else {
                        let at = globals.fonts.len() + fonts.len();
                        if at >= MAX_FONTS {
                            let why = format!("more than {MAX_FONTS} fonts in xls");
                            return Err(Error::new(ErrorKind::LimitExceeded, why));
                        }
                        budget.reserve(2 * size_of::<Record>() + record.data.len())?;
                        fonts.push(record);
                        at
                    };
                    // [MS-XLS] 2.5.129: 4 names no Font record.
                    fit(if at < 4 { at } else { at + 1 }, "ifnt")
                })?;
                self.strings.add(rich.text(), &runs, budget)?
            }
        };
        let index = self.existing.saturating_add(index);
        if index >= MAX_UNIQUE {
            let why = "a string beyond the 8,388,479 of the xls shared strings table";
            return Err(Error::new(ErrorKind::LimitExceeded, why));
        }
        Ok(index)
    }

    /// `dsst` of the table with the new entries.
    pub(super) fn dsst(&self) -> u32 {
        bucket_of(self.existing.saturating_add(self.strings.counts().0))
    }
}

/// What [`Moves`](super::rewrite::Moves) does to the Strings of the stream.
pub(super) struct StringsEdit {
    new: RefCell<NewStrings>,
    globals: Globals,
    table: Table,
    dsst: u32,
    /// The `LabelSst` records that the changes replace.
    replaced: u32,
    /// The name of each Sheet by the position of its BOF.
    sheets: BTreeMap<u64, String>,
}

impl StringsEdit {
    pub(super) fn new(
        new: NewStrings,
        globals: Globals,
        table: Table,
        replaced: u32,
        sheets: BTreeMap<u64, String>,
    ) -> Self {
        Self {
            dsst: new.dsst(),
            new: RefCell::new(new),
            globals,
            table,
            replaced,
            sheets,
        }
    }

    /// Writes to `out` what goes before the record at `old` of the Globals
    /// Substream, whose new position is `new`, and returns its length.
    ///
    /// # Errors
    ///
    /// Those of writing the table.
    pub(super) fn before(
        &self,
        old: u64,
        new: u64,
        infos: &mut Vec<(u32, u16)>,
        out: &mut dyn Write,
    ) -> Result<u64> {
        let failed = |source| Error::io("cannot write the output", source);
        let mut written = 0;
        if old == self.globals.after_fonts.unwrap_or(self.globals.eof) {
            for font in &self.new.borrow().fonts {
                font.write_to(out).map_err(failed)?;
                written += font.len();
            }
        }
        // A file without a table gets one where its `ExtSST` is, or at the
        // end.
        let anchor = self.globals.ext_sst.unwrap_or(self.globals.eof);
        if self.globals.sst.is_none() && old == anchor {
            let mut head = Vec::new();
            head.extend(self.counts().0.to_le_bytes());
            head.extend(self.counts().1.to_le_bytes());
            infos.clear();
            written += self.append(head, true, new + written, infos, out)?;
            written += self.ext_sst(infos, out)?;
        } else if self.globals.sst.is_some() && old == self.table.after {
            written += self.ext_sst(infos, out)?;
        }
        Ok(written)
    }

    /// `cstTotal` and `cstUnique` once saved, given the `cstTotal` of the file.
    fn totals(&self, total: u32) -> (u32, u32) {
        let (unique, added) = self.new.borrow().strings.counts();
        let total = total.saturating_sub(self.replaced).saturating_add(added);
        (total, self.table.count.saturating_add(unique))
    }

    fn counts(&self) -> (u32, u32) {
        self.totals(0)
    }

    fn ext_sst(&self, infos: &[(u32, u16)], out: &mut dyn Write) -> Result<u64> {
        let record = ext_sst(self.dsst, infos)?;
        if record.data.len() > MAX_DATA {
            return Err(broken("the Shared Strings Table has more than it says"));
        }
        record
            .write_to(out)
            .map_err(|source| Error::io("cannot write the output", source))?;
        Ok(record.len())
    }

    fn append(
        &self,
        data: Vec<u8>,
        sst: bool,
        at: u64,
        infos: &mut Vec<(u32, u16)>,
        out: &mut dyn Write,
    ) -> Result<u64> {
        let packer = Packer::continuing(data, sst);
        let place = (self.table.count, self.dsst);
        let new = &mut self.new.borrow_mut().strings;
        new.append(packer, out, place, at, infos)
    }

    /// Takes the `data` of the record at `old` of the `SST` of the file, the
    /// `SST` record itself or a `Continue`, whose new position is `new`, while
    /// that of the `SST` record is `start`. `Some` with the bytes written in its
    /// place; `None` if it is copied as it is.
    ///
    /// # Errors
    ///
    /// Those of writing the table.
    pub(super) fn fragment(
        &self,
        data: &mut Vec<u8>,
        (old, new, start): (u64, u64, u64),
        infos: &mut Vec<(u32, u16)>,
        out: &mut dyn Write,
    ) -> Result<Option<u64>> {
        let Some(sst) = self.globals.sst else {
            return Ok(None);
        };
        if old == sst && data.len() >= 8 {
            let (total, unique) = self.totals(get_u32(data, 0).unwrap_or_default());
            data[0..4].copy_from_slice(&total.to_le_bytes());
            data[4..8].copy_from_slice(&unique.to_le_bytes());
            infos.clear();
            for &(at, offset) in &self.table.portions {
                let ib = fit::<u32, _>(start + at, "ib")?;
                infos.push((ib, fit::<u16, _>(offset, "cbOffset")?));
            }
        }
        let (end, used) = self.table.end;
        if old < end {
            return Ok(None);
        }
        // Past the last entry there is nothing to keep.
        if old > end {
            return Ok(Some(0));
        }
        data.truncate(used);
        let data = std::mem::take(data);
        self.append(data, old == sst, new, infos, out).map(Some)
    }

    /// Moves what a chart counts past the Fonts of the Globals by those added.
    pub(super) fn move_chart_fonts(&self, record: u16, data: &mut [u8]) {
        let (first, step) = match record {
            FONT_X => (0, usize::MAX),
            FBI | FBI2 => (8, usize::MAX),
            FRT_FONT_LIST => (10, 4),
            _ => return,
        };
        let added = self.new.borrow().fonts.len();
        let count = self.globals.fonts.len();
        for at in (first..data.len().saturating_sub(1)).step_by(step) {
            let ifnt = usize::from(u16_at(data, at));
            if ifnt > count
                && let Ok(moved) = u16::try_from(ifnt + added)
            {
                data[at..at + 2].copy_from_slice(&moved.to_le_bytes());
            }
        }
    }

    /// A kept `LabelSst` of the Sheet at `sheet` that points past the table
    /// would show a new String (spec §9.6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for one.
    pub(super) fn check_label(&self, data: &[u8], sheet: u64) -> Result<()> {
        if get_u32(data, 6).is_none_or(|index| index < self.table.count) {
            return Ok(());
        }
        let mut at = Location::default()
            .with_row(u32::from(u16_at(data, 0)))
            .with_column(u16_at(data, 2));
        if let Some(name) = self.sheets.get(&sheet) {
            at = at.with_sheet(name);
        }
        Err(broken("the Cell points past the Shared Strings Table").with_location(at))
    }
}
