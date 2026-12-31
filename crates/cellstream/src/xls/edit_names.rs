//! The Sheets that Editing renames in an xls (spec §9.6). The Formulas cite a
//! Sheet by its number, but some records have its name: the sources of the
//! pivot tables, of the consolidations and of the query tables, the pivot
//! charts, and the links of the Cells and of the shapes. Those of the shapes
//! are inside the drawing of a Sheet, a tree of [MS-ODRAW] whose lengths grow
//! with them, cut in records anywhere: [`NewNames::read`] finds them before the
//! stream is written again.

use std::collections::BTreeMap;
use std::io::{Read, Seek};
use std::ops::Range;

use super::edit_removed::{Removal, cites_gone};
use super::record::{Chars, MAX_DATA, kind, short_xl_unicode_string};
use super::records::{Records, broken};
use crate::formula::rename_place;
use crate::le::{get_u16, get_u32, u16_at};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{Cited, Now, Renames};
use crate::{Error, ErrorKind, Location, Result};

/// [MS-XLS] 2.4.140 `HLink`: the Hyperlink Object is after `ref8` and the
/// CLSID; in a shape ([MS-ODRAW] 2.2.60 `IHlink`) after the CLSID.
const LINK_OF_CELL: usize = 24;
const LINK_OF_SHAPE: usize = 16;

/// [MS-OSHARED] 2.3.7.1 Hyperlink Object: its version, and the flags
/// `hlstmfHasMoniker`, of a link to something else than a place of this
/// Workbook, `hlstmfHasLocationStr`, `hlstmfHasDisplayName` and
/// `hlstmfHasFrameName`.
const LINK_VERSION: u32 = 2;
const HAS_MONIKER: u32 = 0x01;
const HAS_LOCATION: u32 = 0x08;
const HAS_DISPLAY_NAME: u32 = 0x10;
const HAS_FRAME_NAME: u32 = 0x80;

/// [MS-ODRAW] 2.2.9 to 2.2.11: the tables of the properties of a shape, and
/// 2.3.4.5 `pihlShape`, the link, without `fBid` and `fComplex`.
pub(super) const OPTIONS: [u16; 3] = [0xF00B, 0xF121, 0xF122];
const LINK_PROPERTY: u16 = 0x0382;
const PROPERTY_ID: u16 = 0x3FFF;
pub(super) const COMPLEX: u16 = 0x8000;

/// The containers inside one another in a drawing: groups of shapes nest, and
/// Excel makes no more than a few.
const MAX_DEPTH: usize = 64;

/// The Sheets that a save renames, for the records that name them.
pub(super) struct NewNames {
    /// The new names, by the number of the `BoundSheet8` of the file.
    bounds: BTreeMap<usize, String>,
    renames: Renames,
    /// The Sheets by the position of their BOF, for the errors.
    sheets: BTreeMap<u64, String>,
    /// The new data of the `MsoDrawing` records that change, and of the
    /// `Continue` records with more of a drawing, by the position of each.
    drawings: BTreeMap<u64, Vec<u8>>,
}

/// The drawing of a substream, as its records come.
#[derive(Default)]
pub(super) struct Drawing {
    pub(super) data: Vec<u8>,
    /// The position of each record, and where its bytes end in `data`.
    pieces: Vec<(u64, usize)>,
    /// Those of `data` and of `pieces`.
    held: (Charge, Charge),
}

impl Drawing {
    /// Takes what `record`, the one just read, and the `Continue` records after
    /// it have of the drawing. Once it has gone past a record, Excel writes all
    /// the rest in `Continue` records, also after the objects: an `Obj`, the
    /// EOF of a chart, a `TxO` with those of its text and of its formats
    /// ([MS-XLS] 2.4.329).
    pub(super) fn take<R: Read + Seek>(
        &mut self,
        record: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        // What the next ones are of the object: an `Obj` in more records, the
        // characters left of a text and the bytes left of its formats.
        let (mut full, mut text, mut runs) = (false, 0, 0);
        match record {
            kind::MSO_DRAWING => self.piece(records, budget)?,
            kind::OBJ => full = records.left() >= MAX_DATA,
            kind::TX_O => {
                // `cchText` and `cbRuns`.
                let mut head = [0; 14];
                if records.left() >= head.len() {
                    records.read(&mut head)?;
                }
                text = usize::from(u16_at(&head, 10));
                runs = usize::from(u16_at(&head, 12));
            }
            kind::EOF => {}
            _ => return Ok(()),
        }
        while records.next_fragment()? {
            let len = records.left();
            if full {
                full = len >= MAX_DATA;
            } else if text > 0 {
                let mut flags = [0];
                if len > 0 {
                    records.read(&mut flags)?;
                }
                let width = if flags[0] & 1 == 1 { 2 } else { 1 };
                text = text.saturating_sub(records.left() / width);
            } else if runs > 0 {
                runs = runs.saturating_sub(len);
            } else {
                self.piece(records, budget)?;
            }
        }
        Ok(())
    }

    /// Gives its bytes back to the Memory Budget.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        self.held.0.clear(budget);
        self.held.1.clear(budget);
    }

    /// Takes the current fragment.
    fn piece<R: Read + Seek>(
        &mut self,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let (from, left) = (self.data.len(), records.left());
        self.held.0.reserve(&mut self.data, left, budget)?;
        self.data.resize(from + left, 0);
        records.read(&mut self.data[from..])?;
        let piece = (records.fragment_start(), self.data.len());
        self.held.1.push(&mut self.pieces, piece, budget)
    }
}

/// Bytes that change, and those in their place.
type Edit = (Range<usize>, Vec<u8>);

impl NewNames {
    /// The new names of the Sheets of the file, `bounds` by the number of their
    /// `BoundSheet8`, and the drawings of `records` that `renames` change, but
    /// for the Sheets of `removal`; `sheets` are the names by the position of
    /// the BOF.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a drawing that seems to cite a renamed
    /// Sheet and cannot be read, [`ErrorKind::Corrupt`] for a stream that ends
    /// inside a substream and [`ErrorKind::MemoryBudgetExceeded`] if a drawing
    /// does not fit.
    pub(super) fn read<R: Read + Seek>(
        records: &mut Records<R>,
        (bounds, renames): (BTreeMap<usize, String>, Renames),
        (sheets, removal): (BTreeMap<u64, String>, Option<&Removal>),
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut names = Self {
            bounds,
            renames,
            sheets,
            drawings: BTreeMap::new(),
        };
        // One for each substream open now: a chart in a Sheet has its own.
        let (mut open, mut opened) = (Vec::<Drawing>::new(), Charge::default());
        let mut top = 0;
        records.seek(0)?;
        loop {
            let record = match records.next() {
                Ok(Some(record)) if !open.is_empty() || record == kind::BOF => record,
                Ok(None) if !open.is_empty() => return Err(broken("a substream has no EOF")),
                Err(error) if !open.is_empty() || error.kind() != ErrorKind::Corrupt => {
                    return Err(error);
                }
                // What follows the last Sheet.
                _ => break,
            };
            match record {
                kind::BOF => {
                    if open.is_empty() {
                        top = records.record_start();
                    }
                    opened.push(&mut open, Drawing::default(), budget)?;
                }
                kind::EOF => {
                    if let Some(mut drawing) = open.pop() {
                        if !removal.is_some_and(|removal| removal.has_substream(top)) {
                            names.change_drawing(&drawing, top, charge, budget)?;
                        }
                        drawing.release(budget);
                    }
                }
                _ => {}
            }
            // After an EOF, that of a chart, the Sheet goes on.
            if let Some(drawing) = open.last_mut() {
                drawing.take(record, records, budget)?;
            }
        }
        opened.clear(budget);
        Ok(names)
    }

    /// Keeps the records of `drawing`, in the Sheet at `top`, that change.
    fn change_drawing(
        &mut self,
        drawing: &Drawing,
        top: u64,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let data = &drawing.data;
        let Some(edits) = self.drawing_edits(data) else {
            return self.check_unread(data, "a link in the drawings", top, None);
        };
        if edits.is_empty() {
            return Ok(());
        }
        let mut from = 0;
        for &(position, to) in &drawing.pieces {
            let old = data.get(from..to).unwrap_or_default();
            let new = piece(old, &edits, from..to);
            if old != new {
                charge.add(budget, new.len() + size_of::<(u64, Vec<u8>)>())?;
                self.drawings.insert(position, new);
            }
            from = to;
        }
        Ok(())
    }

    /// The new data of the record at `position`, if it is of a drawing that
    /// changes there: they can be longer than a record.
    pub(super) fn drawing(&self, position: u64) -> Option<&[u8]> {
        self.drawings.get(&position).map(Vec::as_slice)
    }

    /// What changes in the drawing `data`, in order; `None` if it cannot be
    /// read.
    fn drawing_edits(&self, data: &[u8]) -> Option<Vec<Edit>> {
        let mut edits = Vec::new();
        // How much the record at each position grows.
        let mut grown = BTreeMap::<usize, i64>::new();
        // The containers around `at`: where each starts and ends.
        let mut open: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        while at < data.len() {
            while open.last().is_some_and(|&(_, end)| end <= at) {
                open.pop();
            }
            // [MS-ODRAW] 2.2.1: `recVer` and `recInstance`, `recType`,
            // `recLen`.
            let head = get_u16(data, at)?;
            let kind = get_u16(data, at + 2)?;
            let start = at + 8;
            let end = start.checked_add(get_u32(data, at + 4)? as usize)?;
            if end > open.last().map_or(data.len(), |&(_, end)| end) {
                return None;
            }
            if head & 0x0F == 0x0F {
                if open.len() == MAX_DEPTH {
                    return None;
                }
                open.push((at, end));
                at = start;
                continue;
            }
            if OPTIONS.contains(&kind) {
                let count = usize::from(head >> 4);
                let more = self.option_edits(data, (start..end, count), &mut edits)?;
                if more != 0 {
                    for header in open.iter().map(|&(header, _)| header).chain([at]) {
                        *grown.entry(header).or_default() += more;
                    }
                }
            }
            at = end;
        }
        for (header, more) in grown {
            let len = i64::from(get_u32(data, header + 4)?) + more;
            let len = u32::try_from(len).ok()?;
            edits.push((header + 4..header + 8, len.to_le_bytes().into()));
        }
        edits.sort_unstable_by_key(|(range, _)| range.start);
        Some(edits)
    }

    /// Adds to `edits` what changes in the `count` properties of a shape at
    /// `at`, and returns how much they grow.
    fn option_edits(
        &self,
        data: &[u8],
        (at, count): (Range<usize>, usize),
        edits: &mut Vec<Edit>,
    ) -> Option<i64> {
        // 2.2.7 OfficeArtFOPTE: `opid`, then `op`, the length of the complex
        // data, which come after all of them in their order.
        let mut start = at.start + 6 * count;
        let mut more = 0;
        for property in (at.start..start).step_by(6) {
            let id = get_u16(data, property)?;
            let op = get_u32(data, property + 2)?;
            if id & COMPLEX == 0 {
                continue;
            }
            let end = start.checked_add(op as usize)?;
            if end > at.end {
                return None;
            }
            if id & PROPERTY_ID == LINK_PROPERTY && end > start {
                let object = data.get(start + LINK_OF_SHAPE..end)?;
                if let Cited::New(new) = self.link(object)? {
                    let len = u32::try_from(LINK_OF_SHAPE + new.len()).ok()?;
                    more += i64::from(len) - i64::from(op);
                    edits.push((property + 2..property + 6, len.to_le_bytes().into()));
                    edits.push((start + LINK_OF_SHAPE..end, new));
                }
            }
            start = end;
        }
        Some(more)
    }

    /// The Hyperlink Object `object` with the Sheet it leads to under its new
    /// name; `None` if it cannot be read.
    fn link(&self, object: &[u8]) -> Option<Cited<Vec<u8>>> {
        if get_u32(object, 0)? != LINK_VERSION {
            return None;
        }
        let flags = get_u32(object, 4)?;
        if flags & HAS_MONIKER != 0 || flags & HAS_LOCATION == 0 {
            return Some(Cited::Same);
        }
        // Each a HyperlinkString (2.3.7.9): the characters with the final NUL,
        // then UTF-16.
        let end = |at: usize| {
            let len = (get_u32(object, at)? as usize).checked_mul(2)?;
            (at + 4).checked_add(len).filter(|&end| end <= object.len())
        };
        let mut at = 8;
        for flag in [HAS_DISPLAY_NAME, HAS_FRAME_NAME] {
            if flags & flag != 0 {
                at = end(at)?;
            }
        }
        let after = end(at)?;
        let place = wide_text(object.get(at + 4..after)?)?;
        let Some(new) = rename_place(&place, |name| self.renames.new_name(name)) else {
            return Some(Cited::Same);
        };
        let units: Vec<u16> = new.encode_utf16().chain([0]).collect();
        let mut out = object.get(..at)?.to_vec();
        out.extend(u32::try_from(units.len()).ok()?.to_le_bytes());
        out.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
        out.extend(object.get(after..)?);
        Some(Cited::New(out))
    }

    /// Changes the `data` of a record of the substream that starts at `top`
    /// where it names a Sheet, also inside a chart; `bound` is the number of
    /// the next `BoundSheet8`. `false` if the record goes with its Sheet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for one that cites a removed Sheet, that
    /// seems to cite a changed one and cannot be read, or that has no room for
    /// the new name.
    pub(super) fn record(
        &self,
        record: u16,
        data: &mut Vec<u8>,
        (top, bound): (u64, usize),
    ) -> Result<bool> {
        let mut cell = None;
        let (new, what) = match record {
            // [MS-XLS] 2.4.28: `lbPlyPos`, the flags, the name.
            kind::BOUND_SHEET8 => {
                if top == 0
                    && let Some(name) = self.bounds.get(&bound)
                {
                    data.truncate(6);
                    data.extend(short_xl_unicode_string(name)?);
                }
                return Ok(true);
            }
            // 2.4.86 DConRef: the range, 2.4.83 DConBin: a built-in name, and
            // 2.4.85 DConName: a name, each before the `stFile` it is of.
            kind::D_CON_REF => (self.source(data, 6), SOURCE),
            kind::D_CON_BIN => (self.source(data, 4), SOURCE),
            kind::D_CON_NAME => {
                let name = get_u16(data, 0).and_then(|cch| string(data, 2, cch.into()));
                let source = name.and_then(|name| {
                    let goes = self.renames.gone_names.has(&name.text, None);
                    let source = self.source(data, name.end)?;
                    Some(if goes { Cited::Gone } else { source })
                });
                (source, SOURCE)
            }
            kind::D_CONN => match self.connection(data) {
                Cited::Gone => return Ok(false),
                new => (Some(new), "a connection"),
            },
            kind::SX_VIEW_LINK => (self.pivot_chart(data), "a pivot chart"),
            kind::H_LINK => {
                cell = get_u16(data, 0).zip(get_u16(data, 4));
                let link = data.get(LINK_OF_CELL..).and_then(|link| self.link(link));
                let link = link.map(|link| match link {
                    Cited::New(new) => Cited::New([&data[..LINK_OF_CELL], &new].concat()),
                    same => same,
                });
                (link, "a link")
            }
            _ => return Ok(true),
        };
        match new {
            Some(Cited::New(new)) if new.len() <= MAX_DATA => *data = new,
            Some(Cited::New(_)) | None => self.check_unread(data, what, top, cell)?,
            Some(Cited::Same) => {}
            Some(Cited::Gone) => return Err(cites_gone(what).with_location(self.place(top, cell))),
        }
        Ok(true)
    }

    fn place(&self, top: u64, cell: Option<(u16, u16)>) -> Location {
        let mut at = Location::default();
        if let Some(sheet) = self.sheets.get(&top) {
            at = at.with_sheet(sheet.as_str());
        }
        if let Some((row, column)) = cell {
            at = at.with_row(row.into()).with_column(column);
        }
        at
    }

    /// The error of `what`, which cannot be read, if its `data` mention a
    /// renamed Sheet.
    fn check_unread(
        &self,
        data: &[u8],
        what: &str,
        top: u64,
        cell: Option<(u16, u16)>,
    ) -> Result<()> {
        let wide = |from: usize| {
            let pairs = data.get(from..).unwrap_or_default().as_chunks::<2>().0;
            let units: Vec<u16> = pairs.iter().map(|&unit| u16::from_le_bytes(unit)).collect();
            String::from_utf16_lossy(&units)
        };
        let narrow = || {
            data.iter()
                .map(|&byte| char::from(byte))
                .collect::<String>()
        };
        let mentioned = |text: String| self.renames.is_mentioned(&text);
        if !(mentioned(wide(0)) || mentioned(wide(1)) || mentioned(narrow())) {
            return Ok(());
        }
        let why = format!(
            "{what} that seems to cite a renamed or removed Sheet cannot be read or changed"
        );
        Err(Error::new(ErrorKind::EditRefused, why).with_location(self.place(top, cell)))
    }

    /// The data of a `DConRef`, `DConName` or `DConBin` whose `cchFile` is at
    /// `at`. [MS-XLS] 2.5.69 `DConFile`: a Sheet of this Workbook is 0x02 and
    /// its name, without apostrophes.
    fn source(&self, data: &[u8], at: usize) -> Option<Cited<Vec<u8>>> {
        let count = usize::from(get_u16(data, at)?);
        if count == 0 {
            return Some(Cited::Same);
        }
        let file = string(data, at + 2, count)?;
        let sheet = file.text.strip_prefix('\u{2}');
        let new = match sheet.and_then(|sheet| self.renames.now(sheet, 0)) {
            Some(Now::Named(new)) => new,
            Some(Now::Gone(_)) => return Some(Cited::Gone),
            None => return Some(Cited::Same),
        };
        let new = characters(&format!("\u{2}{new}"), file.wide);
        let mut out = data.get(..at)?.to_vec();
        out.extend(u16::try_from(new.count).ok()?.to_le_bytes());
        out.push(new.high_byte.into());
        // Bytes that are not used can follow, as many as a character has.
        let unused = data.len() - file.end;
        let one = if file.wide { 2 } else { 1 };
        let unused = if unused == one { new.width() } else { unused };
        out.extend(new.bytes);
        out.resize(out.len() + unused, 0);
        Some(Cited::New(out))
    }

    /// The data of a [MS-XLS] 2.4.316 `SXViewLink`: `[Book.xls]Sheet!Pivot`
    /// after the 6 bytes of its header.
    fn pivot_chart(&self, data: &[u8]) -> Option<Cited<Vec<u8>>> {
        let link = string(data, 7, (*data.get(6)?).into())?;
        let new = match self.raw_place(&link.text) {
            Cited::New(new) => characters(&new, link.wide),
            Cited::Same => return Some(Cited::Same),
            Cited::Gone => return Some(Cited::Gone),
        };
        let mut out = data.get(..6)?.to_vec();
        out.push(u8::try_from(new.count).ok()?);
        out.push(new.high_byte.into());
        out.extend(new.bytes);
        out.extend(data.get(link.end..)?);
        Some(Cited::New(out))
    }

    /// The data of a [MS-XLS] 2.4.84 `DConn`, which end with what the
    /// connection is of (2.5.72 `DConnId`): for a query table 1, the length of `Sheet!Name` on 4
    /// bytes and on 2, and its characters.
    fn connection(&self, data: &[u8]) -> Cited<Vec<u8>> {
        let at_end = |width: usize, count: usize| {
            let at = data.len().checked_sub(8 + width * count)?;
            let long = u32::try_from(count).ok();
            let found = data.get(at) == Some(&1)
                && get_u32(data, at + 1) == long
                && get_u16(data, at + 5).map(u32::from) == long;
            found.then(|| string(data, at + 7, count))?.map(|s| (at, s))
        };
        let found = [1, 2].into_iter().find_map(|width| {
            let mut counts = 1..=data.len() / width;
            counts.find_map(|count| at_end(width, count).filter(|(_, s)| s.end == data.len()))
        });
        let Some((at, name)) = found else {
            return Cited::Same;
        };
        let new = match self.raw_place(&name.text) {
            Cited::New(new) => characters(&new, name.wide),
            Cited::Same => return Cited::Same,
            Cited::Gone => return Cited::Gone,
        };
        let (Ok(long), Ok(short)) = (u32::try_from(new.count), u16::try_from(new.count)) else {
            return Cited::Same;
        };
        let mut out = data.get(..=at).unwrap_or_default().to_vec();
        out.extend(long.to_le_bytes());
        out.extend(short.to_le_bytes());
        out.push(new.high_byte.into());
        out.extend(new.bytes);
        Cited::New(out)
    }

    /// `text`, a Sheet without apostrophes, `!` and a name of it, after the
    /// file in brackets if there is one. Both names can have a `!`.
    fn raw_place(&self, text: &str) -> Cited<String> {
        let file = match text.find(']') {
            Some(end) if text.starts_with('[') => end + 1,
            _ => 0,
        };
        let (file, place) = text.split_at(file);
        let new = place.match_indices('!').find_map(|(at, _)| {
            let (sheet, name) = place.split_at(at);
            Some(match self.renames.now(sheet, 0)? {
                Now::Named(new) => Cited::New(format!("{file}{new}{name}")),
                Now::Gone(_) => Cited::Gone,
            })
        });
        new.unwrap_or(Cited::Same)
    }
}

/// What a `DConRef`, `DConName` or `DConBin` is, for the errors.
const SOURCE: &str = "the source of a pivot table or of a consolidation";

/// The characters of a string read by [`string`].
struct Characters {
    text: String,
    wide: bool,
    /// Where they end.
    end: usize,
}

/// The `count` characters after the byte of flags at `at`, as in
/// [MS-XLS] 2.5.296 `XLUnicodeStringNoCch`; `None` if they are not there, or
/// not a text.
fn string(data: &[u8], at: usize, count: usize) -> Option<Characters> {
    let wide = data.get(at)? & 1 == 1;
    let end = (at + 1).checked_add(if wide { 2 * count } else { count })?;
    let bytes = data.get(at + 1..end)?;
    let text = if wide {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&unit| u16::from_le_bytes(unit))
            .collect();
        String::from_utf16(&units).ok()?
    } else {
        bytes.iter().map(|&byte| char::from(byte)).collect()
    };
    Some(Characters { text, wide, end })
}

/// The characters of `text` as BIFF8 holds them, of two bytes each also where
/// one is enough if they are `wide` in the file.
fn characters(text: &str, wide: bool) -> Chars {
    let mut chars = Chars::new(text);
    if wide && !chars.high_byte {
        chars.high_byte = true;
        chars.bytes = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    }
    chars
}

/// The text in UTF-16 of `bytes`, up to its first NUL.
fn wide_text(bytes: &[u8]) -> Option<String> {
    let units = bytes.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units
        .map(|&unit| u16::from_le_bytes(unit))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16(&units).ok()
}

/// `data`, the bytes of a drawing at `at`, after the `edits` of the drawing,
/// which are in order. The bytes that an edit adds go with the last one it
/// replaces.
pub(super) fn piece(data: &[u8], edits: &[Edit], at: Range<usize>) -> Vec<u8> {
    let copied = |from: usize, to: usize| {
        let bytes = data.get(from - at.start..to - at.start);
        bytes.unwrap_or_default()
    };
    let mut out = Vec::new();
    let mut from = at.start;
    let first = edits.partition_point(|(range, _)| range.end <= at.start);
    for (range, new) in edits.iter().skip(first) {
        if range.start >= at.end {
            break;
        }
        let start = range.start.max(at.start);
        out.extend(copied(from, start));
        let last = if range.end <= at.end {
            new.len()
        } else {
            new.len().min(at.end - range.start)
        };
        let first = last.min(start - range.start);
        out.extend(new.get(first..last).unwrap_or_default());
        from = range.end.min(at.end);
    }
    out.extend(copied(from, at.end));
    out
}

/// The new `data` of a record of a drawing: whole, also without any, or in
/// more records past the limit of one.
pub(super) fn pieces(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let none = data.is_empty().then_some(data);
    none.into_iter().chain(data.chunks(MAX_DATA))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `data` of a `record` after the renames of `data` and `a!b`.
    fn renamed(record: u16, data: &[u8]) -> Result<Vec<u8>> {
        let mut renames = Renames::default();
        renames.push("data", "Ω 1");
        renames.push("a!b", "x");
        let names = NewNames {
            bounds: BTreeMap::new(),
            renames,
            sheets: BTreeMap::new(),
            drawings: BTreeMap::new(),
        };
        let mut data = data.to_vec();
        names.record(record, &mut data, (9, 0))?;
        Ok(data)
    }

    // [MS-XLS] 2.4.83: `nBuiltin`, three bytes, `cchFile`, `stFile`, and as
    // many bytes as a character. A name past Latin-1 makes them two.
    #[test]
    fn the_source_of_a_built_in_name() {
        let old = [&[6, 0, 0, 0, 5, 0, 0, 2][..], b"DATA", &[0]].concat();
        let new = [6, 0, 0, 0, 4, 0, 1, 2, 0, 0xA9, 3, b' ', 0, b'1', 0, 0, 0];
        assert_eq!(renamed(kind::D_CON_BIN, &old).unwrap(), new);
        // 2.5.69 `simple-file-path-dcon`: a Sheet of another Workbook.
        let other = [&[6, 0, 0, 0, 5, 0, 0, 1][..], b"data"].concat();
        assert_eq!(renamed(kind::D_CON_BIN, &other).unwrap(), other);
        // The Sheet of the record itself.
        let own = [6, 0, 0, 0, 0, 0];
        assert_eq!(renamed(kind::D_CON_BIN, &own).unwrap(), own);
        // Cut short, it is refused only if it says the name.
        let error = renamed(kind::D_CON_BIN, &old[..old.len() - 1]);
        assert!(error.is_ok());
        let cut = [&[6, 0, 0, 0, 9, 0, 0, 2][..], b"data"].concat();
        let error = renamed(kind::D_CON_BIN, &cut).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::EditRefused);
        let cut = [&[6, 0, 0, 0, 9, 0, 0, 2][..], b"date"].concat();
        assert_eq!(renamed(kind::D_CON_BIN, &cut).unwrap(), cut);
    }

    // [MS-XLS] 2.4.316: a Sheet and a pivot table can both have a `!`, and the
    // text no more than 255 characters.
    #[test]
    fn the_pivot_table_of_a_chart() {
        let link = |text: &str| {
            let cch = u8::try_from(text.len()).unwrap();
            [&[0x58, 8, 0, 0, 0, 0, cch, 0][..], text.as_bytes()].concat()
        };
        let new = |text: &str| renamed(kind::SX_VIEW_LINK, &link(text));
        assert_eq!(
            new("[data!x.xls]a!b!p!q").unwrap(),
            link("[data!x.xls]x!p!q")
        );
        assert_eq!(new("a!b").unwrap(), link("a!b"));
        let wide = format!("data!{}", "p".repeat(250));
        assert_eq!(new(&wide).unwrap()[6..12], [254, 1, 0xA9, 3, b' ', 0]);
        // `other` grows past what `cch` counts.
        let mut renames = Renames::default();
        renames.push("data", "A longer name");
        let names = NewNames {
            bounds: BTreeMap::new(),
            renames,
            sheets: BTreeMap::new(),
            drawings: BTreeMap::new(),
        };
        let error = names.record(kind::SX_VIEW_LINK, &mut link(&wide), (9, 0));
        assert_eq!(error.unwrap_err().kind(), ErrorKind::EditRefused);
    }
}
