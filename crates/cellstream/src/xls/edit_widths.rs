//! The column widths that Editing changes in a Sheet of an xls (spec §5.4,
//! §9.6): one pass on its records plans them, as for the `<col>` of an xlsx,
//! and the one that writes the Workbook follows the plan.
//!
//! The records are [MS-XLS] 2.4.53 `ColInfo`, 2.4.89 `DefColWidth` and 2.4.98
//! `DxGCol`, in the order of 2.1.7.20.5.

use std::collections::BTreeMap;
use std::io::{Read, Seek};

use super::cell_order::is_cell;
use super::record::{Record, kind};
use super::records::{Records, broken};
use super::rows::COL_INFO;
use super::sheet::{COL_INFO_HIDDEN, COL_INFO_USER_SET, MAX_COLUMN};
use super::stylesheet::DEFAULT_XF;
use crate::columns::DigitWidth;
use crate::error::fit;
use crate::le::u16_at;
use crate::memory::{Charge, MemoryBudget};
use crate::reader::WidthRange;
use crate::xlsx::edit_widths::{Col, NewWidths, Piece, Width, divide};
use crate::{Location, Result};

/// The `fBestFit` bit of a `ColInfo`: it goes with its width, as `fHidden` and
/// `fUserSet` do.
const BEST_FIT: u16 = 0x0004;
const OF_WIDTH: u16 = COL_INFO_HIDDEN | COL_INFO_USER_SET | BEST_FIT;
/// The bytes of a `ColInfo`: up to its options, then 2 reserved ones.
const LEN: usize = COL_INFO + 2;
/// The records that come after `DxGCol` in a Worksheet: `MergeCells`, `LRng`,
/// `Qsi`, `PhoneticInfo`, `CondFmt`, `CondFmt12`, `HLink`, `DVal`,
/// `CodeName`, `WebPub`, `CellWatch`, `SheetExt`, `FeatHdr`, `Feat`,
/// `FeatHdr11`, `Feature11`, `Feature12` and `EOF`.
pub(super) const AFTER_DX_GCOL: [u16; 18] = [
    kind::MERGE_CELLS,
    0x015F,
    0x01AD,
    0x00EF,
    0x01B0,
    0x0879,
    0x01B8,
    0x01B2,
    0x01BA,
    0x0801,
    0x086C,
    0x0862,
    0x0867,
    0x0868,
    0x0871,
    kind::FEATURE11,
    kind::FEATURE12,
    kind::EOF,
];

/// What the changes of the widths do to the records of a Sheet.
#[derive(Default)]
pub(super) struct WidthEdit {
    /// By the position of a record of the Sheet: what is written before it,
    /// and whether it stays after that.
    pub(super) at: BTreeMap<u64, (Vec<Record>, bool)>,
    /// The default width changes, so `DefColWidth` takes that of the Writer.
    pub(super) new_default: bool,
}

/// What the pass on a Sheet finds.
#[derive(Default)]
struct Found {
    /// The position and the data of each `ColInfo`.
    infos: Vec<(u64, [u8; LEN])>,
    /// The position of each `DxGCol`, and the last widths of it and of
    /// `DefColWidth`.
    dx_gcols: Vec<u64>,
    dx_gcol: Option<u16>,
    def_col_width: Option<u16>,
    /// The position after the `ColInfo` and `DefColWidth` that come before
    /// the data, that of the data, and that of what comes after `DxGCol`.
    after_columns: Option<u64>,
    data: Option<u64>,
    after_dx_gcol: Option<u64>,
}

/// Plans the changes `given` to the Sheet at `position`, whose errors are at
/// `at`, in digits of `digit`; `charge` counts the plan.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a `ColInfo` cut short
/// or over the columns of another one, or a Sheet without EOF;
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if the plan does not fit; [`ErrorKind::Io`](crate::ErrorKind::Io) if reading
/// fails.
pub(super) fn plan<R: Read + Seek>(
    records: &mut Records<R>,
    position: u64,
    given: NewWidths,
    digit: DigitWidth,
    at: &Location,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<WidthEdit> {
    let found = Found::read(records, position, charge, budget)?;
    let new_default = given.default.map(|width| digit.pixels(width));
    // As the Reader: `DxGCol` wins over the whole characters.
    let precise = |width| digit.stored_width_pixels(f64::from(width) / 256.0);
    let old = found.dx_gcol.and_then(precise).or_else(|| {
        let chars = found.def_col_width;
        chars.map(|chars| digit.base_width_pixels(chars))
    });
    let default = new_default.or(old);
    let default = default.unwrap_or_else(|| digit.default_pixels());
    let mut cols = Vec::new();
    charge.reserve(&mut cols, found.infos.len(), budget)?;
    cols.extend(found.infos.iter().map(|(_, data)| {
        let (first, last) = (u16_at(data, 0), u16_at(data, 2));
        let (xf, flags) = (u16_at(data, 6), u16_at(data, 8));
        Col {
            min: u32::from(first) + 1,
            max: u32::from(last) + 1,
            block: 0,
            bare: xf == DEFAULT_XF && flags & !OF_WIDTH == 0,
            // As the `<col>` of an xlsx without `customWidth`.
            follows: new_default.is_some() && flags & (COL_INFO_HIDDEN | COL_INFO_USER_SET) == 0,
        }
    }));
    // Excel shows a column without a `ColInfo` 64 px wide, whatever `DxGCol`
    // says, when one reaches `colLast` 256 (spec §9.6): there, those that take
    // the default width need one, as Excel writes them.
    let to_the_end = cols.iter().any(|col| col.max > u32::from(MAX_COLUMN) + 1);
    let mut taking: Vec<u16> = Vec::new();
    if to_the_end && default != digit.default_pixels() {
        match new_default {
            Some(_) => taking.extend(0..=MAX_COLUMN),
            None => taking.extend(given.columns.keys()),
        }
    }
    let how = (default, digit);
    let (pieces, mut new) = divide(&cols, given.columns, how, at, charge, budget)?;
    fill(&mut new, &pieces, &taking, default);
    let mut pieces = pieces.into_iter().peekable();
    let mut new = new.into_iter().peekable();
    let new_info = |run: WidthRange| {
        let mut data = [0; LEN];
        data[6..8].copy_from_slice(&DEFAULT_XF.to_le_bytes());
        // The runs as wide as the default are those of `fill`.
        let own = run.pixels != default;
        col_info(data, (run.first, run.last), (run.pixels, own), digit)
    };
    let mut edit = WidthEdit {
        new_default: new_default.is_some(),
        ..WidthEdit::default()
    };
    for (index, &(position, data)) in found.infos.iter().enumerate() {
        let (mut written, mut stays) = (Vec::new(), false);
        while let Some(piece) = pieces.next_if(|piece| piece.col == index) {
            while let Some(run) = new.next_if(|run| u32::from(run.first) + 1 < piece.min) {
                written.push(new_info(run)?);
            }
            let columns = (
                fit(piece.min - 1, "colFirst")?,
                fit(piece.max - 1, "colLast")?,
            );
            written.push(match piece.width {
                Width::Kept if piece.whole => {
                    stays = true;
                    continue;
                }
                Width::Kept => {
                    let mut data = data;
                    data[0..2].copy_from_slice(&u16::to_le_bytes(columns.0));
                    data[2..4].copy_from_slice(&u16::to_le_bytes(columns.1));
                    Record::new(kind::COL_INFO).bytes(&data)
                }
                Width::Default => col_info(data, columns, (default, false), digit)?,
                Width::Own(pixels) => col_info(data, columns, (pixels, true), digit)?,
            });
        }
        if !stays || !written.is_empty() {
            edit.at.insert(position, (written, stays));
        }
    }
    let left = new.map(new_info).collect::<Result<Vec<_>>>()?;
    if let Some(position) = found.after_columns.or(found.data)
        && !left.is_empty()
    {
        edit.at.entry(position).or_insert((Vec::new(), true)).0 = left;
    }
    if new_default.is_some() {
        for &position in &found.dx_gcols {
            edit.at.entry(position).or_insert((Vec::new(), true)).1 = false;
        }
        let place = found.dx_gcols.first().copied().or(found.after_dx_gcol);
        if let Some(position) = place
            && default != digit.default_pixels()
        {
            let width = fit(digit.width_256ths(default), "dxgCol")?;
            let record = Record::new(kind::DX_GCOL).u16(width);
            let entry = edit.at.entry(position).or_insert((Vec::new(), true));
            entry.0.push(record);
        }
    }
    Ok(edit)
}

/// Adds to `new`, in its order, runs of `default` pixels for the columns of
/// `taking`, in order, that neither it nor `pieces` has.
fn fill(new: &mut Vec<WidthRange>, pieces: &[Piece], taking: &[u16], default: u16) {
    let mut had = [false; MAX_COLUMN as usize + 1];
    let spans = pieces.iter().map(|piece| (piece.min - 1, piece.max - 1));
    let runs = new.iter().map(|run| (run.first.into(), run.last.into()));
    for (first, last) in spans.chain(runs) {
        let first = usize::try_from(first).unwrap_or(usize::MAX);
        let columns = had.iter_mut().take(last as usize + 1).skip(first);
        columns.for_each(|column| *column = true);
    }
    let mut gaps: Vec<WidthRange> = Vec::new();
    for &column in taking {
        if had.get(usize::from(column)) != Some(&false) {
            continue;
        }
        match gaps.last_mut() {
            Some(run) if run.last + 1 == column => run.last = column,
            _ => gaps.push(WidthRange {
                first: column,
                last: column,
                pixels: default,
            }),
        }
    }
    new.append(&mut gaps);
    new.sort_unstable_by_key(|run| run.first);
}

/// The `ColInfo` of `data` for the columns from `first` to `last`, `pixels`
/// wide, set by the user or the default one; 0 pixels hide them.
fn col_info(
    mut data: [u8; LEN],
    (first, last): (u16, u16),
    (pixels, own): (u16, bool),
    digit: DigitWidth,
) -> Result<Record> {
    let width: u16 = fit(digit.width_256ths(pixels), "coldx")?;
    let hidden = if pixels == 0 { COL_INFO_HIDDEN } else { 0 };
    let user_set = if own { COL_INFO_USER_SET } else { 0 };
    let flags = u16_at(&data, 8) & !OF_WIDTH | hidden | user_set;
    for (at, value) in [(0, first), (2, last), (4, width), (8, flags)] {
        data[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    Ok(Record::new(kind::COL_INFO).bytes(&data))
}

impl Found {
    fn read<R: Read + Seek>(
        records: &mut Records<R>,
        position: u64,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut found = Self::default();
        records.seek(position)?;
        records.next()?;
        let (mut depth, mut in_columns) = (1_usize, false);
        while depth > 0 {
            let record = records
                .next()?
                .ok_or_else(|| broken("a substream has no EOF"))?;
            let at = records.record_start();
            let outer = depth == 1;
            match record {
                kind::BOF => depth += 1,
                kind::EOF => depth -= 1,
                _ => {}
            }
            if !outer {
                continue;
            }
            let columns = matches!(record, kind::COL_INFO | kind::DEF_COL_WIDTH);
            if found.data.is_none() {
                if in_columns && !columns {
                    found.after_columns = Some(at);
                }
                if is_cell(record)
                    || matches!(
                        record,
                        kind::DIMENSIONS | kind::ROW | kind::WINDOW2 | kind::EOF
                    )
                {
                    found.data = Some(at);
                }
            }
            in_columns = columns;
            if found.after_dx_gcol.is_none() && AFTER_DX_GCOL.contains(&record) {
                found.after_dx_gcol = Some(at);
            }
            let mut data = [0; LEN];
            let len = records.left().min(LEN);
            match record {
                kind::COL_INFO => {
                    if len < COL_INFO {
                        return Err(broken("a ColInfo is cut short"));
                    }
                    records.read(&mut data[..len])?;
                    charge.push(&mut found.infos, (at, data), budget)?;
                }
                kind::DEF_COL_WIDTH if len >= 2 => {
                    records.read(&mut data[..2])?;
                    found.def_col_width = Some(u16_at(&data, 0));
                }
                kind::DX_GCOL => {
                    if len >= 2 {
                        records.read(&mut data[..2])?;
                        found.dx_gcol = Some(u16_at(&data, 0));
                    }
                    charge.push(&mut found.dx_gcols, at, budget)?;
                }
                _ => {}
            }
        }
        Ok(found)
    }
}
