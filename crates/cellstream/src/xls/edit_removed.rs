//! The Sheets that Editing removes from an xls (spec §9.6): what goes with them
//! and what the other records say of them. The Formulas cite a Sheet by the
//! index of an `XTI` and a defined name by that of its `Lbl`, so the `XTI` stay
//! where they are, and those that led to a removed Sheet lead to none; the
//! names, the pivot caches and the Sheets are numbered again.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};
use std::ops::Range;

use super::edit_names::{COMPLEX, Drawing, OPTIONS, piece};
use super::editor::PIVOT_CACHES;
use super::formula::{Citation, FormulaContext, visit_citations};
use super::links::Links;
use super::record::kind;
use super::records::{Records, broken};
use super::strings::HIGH_BYTE;
use crate::le::{get_u16, get_u32, u16_at};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{GoneNames, Renames};
use crate::{Error, ErrorKind, Location, Result};

/// Estimated bytes of an entry of the maps.
const ENTRY_ESTIMATE: usize = 64;

/// The removed Sheets, by their number: that of their `BoundSheet8`, where the
/// new Sheets come after those of the file, in order.
#[derive(Debug, Default, Clone)]
pub(super) struct GoneSheets(BTreeSet<usize>);

impl GoneSheets {
    pub(super) fn insert(&mut self, number: usize) {
        self.0.insert(number);
    }

    pub(super) fn has(&self, number: usize) -> bool {
        self.0.contains(&number)
    }

    /// How many of the first `numbers` Sheets are removed.
    pub(super) fn among(&self, numbers: usize) -> usize {
        self.0.range(..numbers).count()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The place in the end of the Sheet numbered `number`; `None` for a
    /// removed one.
    pub(super) fn place(&self, number: usize) -> Option<usize> {
        (!self.has(number)).then(|| number - self.among(number))
    }

    /// The places of the first and the last Sheet left of those from `first` to
    /// `last`, `None` without one: as in Excel, a range that starts or ends at a
    /// removed Sheet gets shorter.
    pub(super) fn range(&self, first: usize, last: usize) -> Option<(usize, usize)> {
        let mut between = first.min(last)..=first.max(last);
        let low = between.find(|&number| !self.has(number))?;
        let high = between.rfind(|&number| !self.has(number)).unwrap_or(low);
        self.place(low).zip(self.place(high))
    }

    /// [`range`](Self::range) as an `XTI` holds it ([MS-XLS] 2.5.344): -1 for
    /// Sheets that are not there.
    pub(super) fn itabs(&self, first: usize, last: usize) -> (i16, i16) {
        let itab = |place| i16::try_from(place).unwrap_or(-1);
        let left = self.range(first, last);
        left.map_or((-1, -1), |(first, last)| (itab(first), itab(last)))
    }

    /// The name that a removed Sheet has from then on for the `XTI`, which no
    /// other Sheet can take ([MS-XLS] 2.4.28).
    pub(super) fn name(number: usize) -> String {
        format!("\u{0}{number}")
    }
}

/// What an `XTI` leads to.
#[derive(Debug, Clone, Copy, Default)]
struct Xti {
    /// This Workbook.
    own: bool,
    /// Removed Sheets alone.
    gone: bool,
}

/// The `XTI` of a Workbook, to know which Formulas cite a removed Sheet.
#[derive(Debug, Default)]
pub(super) struct Cites(Vec<Xti>);

impl Cites {
    /// Those of the file, of `context`, then the new ones of `links`.
    pub(super) fn new(
        context: &FormulaContext,
        links: Option<&Links>,
        sheets: &GoneSheets,
    ) -> Self {
        let (names, table) = context.links();
        let gone = |(first, last): (usize, usize)| sheets.range(first, last).is_none();
        let of_file = (0..table.xti_count()).map(|ixti| Xti {
            own: table.own_book(ixti),
            gone: table.own_sheets(ixti).is_some_and(gone),
        });
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let new = links.map_or_else(Vec::new, |links| links.numbers(&names));
        let new = new.into_iter().map(|range| Xti {
            own: true,
            gone: range.is_some_and(gone),
        });
        Self(of_file.chain(new).collect())
    }

    fn get(&self, ixti: u16) -> Xti {
        self.0.get(usize::from(ixti)).copied().unwrap_or_default()
    }

    /// Whether the new Formula `rgce` cites a removed Sheet.
    pub(super) fn has_gone(&self, rgce: &[u8]) -> bool {
        let mut gone = false;
        let visited = visit_citations(&mut rgce.to_vec(), |citation| {
            if let Citation::Sheets(ixti) = citation {
                gone |= self.get(ixti).gone;
            }
        });
        gone || visited.is_none()
    }

    /// Whether the defined name of the Formula `rgce` cites removed Sheets and
    /// no others.
    fn only_gone(&self, rgce: &[u8]) -> bool {
        let (mut gone, mut others) = (false, false);
        let visited = visit_citations(&mut rgce.to_vec(), |citation| {
            let (xti, of_name) = match citation {
                Citation::Sheets(ixti) => (self.get(ixti), false),
                Citation::Name(Some(ixti), _) => (self.get(ixti), true),
                Citation::Name(None, _) => return,
            };
            gone |= xti.gone;
            // A name of this Workbook is checked on its own.
            others |= !(xti.gone || of_name && xti.own);
        });
        visited.is_some() && gone && !others
    }
}

/// The error of what cites a removed Sheet.
pub(super) fn cites_gone(what: &str) -> Error {
    let why = format!("{what} cites a removed Sheet, or a defined name that goes with it");
    Error::new(ErrorKind::EditRefused, why)
}

/// What [`Removal::read`] needs of the Workbook.
pub(super) struct Before<'a> {
    pub(super) context: &'a FormulaContext,
    pub(super) gone: &'a GoneSheets,
    /// The positions of the BOF of the removed Sheets.
    pub(super) positions: BTreeSet<u64>,
    /// The names of the Sheets that stay by the position of their BOF.
    pub(super) sheets: BTreeMap<u64, String>,
    /// The number of the first visible Sheet that stays.
    pub(super) first: usize,
}

/// What goes with the removed Sheets of the file, and where the rest goes.
pub(super) struct Removal {
    positions: BTreeSet<u64>,
    sheets: BTreeMap<u64, String>,
    gone: GoneSheets,
    first: usize,
    cites: Cites,
    /// The new index of each `Lbl`, from 1, and of each `SXStreamID`; `None` for
    /// one that goes.
    names: Vec<Option<u32>>,
    caches: Vec<Option<u16>>,
    /// The identifiers of the Sheets ([MS-XLS] 2.4.241 `RRTabId`).
    ids: Vec<u16>,
    /// The changes to the drawing group, whose records are cut anywhere: where
    /// each starts in it, by its position.
    group: Vec<(Range<usize>, Vec<u8>)>,
    group_starts: BTreeMap<u64, usize>,
    /// The paths of the storages and of the streams that go, in capitals.
    storages: BTreeSet<String>,
    /// The `LabelSst` records of the removed Sheets.
    pub(super) labels: u32,
    /// The number of the Sheet that the first window opens on, if that is of
    /// the file, and how many of the removed ones it has selected.
    pub(super) opens_on: usize,
    pub(super) selected: u16,
}

/// Which records of the Globals Substream have been met.
#[derive(Default)]
pub(super) struct Met {
    names: usize,
    caches: usize,
    /// The records that belong to the last one go with it.
    going: bool,
}

/// What the drawings of the Sheets use of the drawing group.
#[derive(Default)]
struct Shapes {
    /// The blips of the Sheets that stay, and how many times the removed ones
    /// use each.
    kept: BTreeSet<u32>,
    gone: BTreeMap<u32, u32>,
    /// The drawings of the removed ones and the number of their shapes.
    drawings: BTreeMap<u32, u32>,
    /// A drawing that cannot be read: which blips it uses is not known.
    unread: bool,
}

impl Removal {
    /// Finds what goes with the removed Sheets of `before`; the defined names
    /// that go are also added to `renames`. All is counted in `charge`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a stream that ends inside a substream,
    /// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`].
    #[expect(
        clippy::too_many_lines,
        reason = "one pass over the records, a few lines for each kind"
    )]
    pub(super) fn read<R: Read + Seek>(
        records: &mut Records<R>,
        before: Before<'_>,
        renames: &mut Renames,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let Before {
            context,
            gone,
            positions,
            sheets,
            first,
        } = before;
        let mut removal = Self {
            positions,
            sheets,
            gone: gone.clone(),
            first,
            cites: Cites::new(context, None, gone),
            names: Vec::new(),
            caches: Vec::new(),
            ids: Vec::new(),
            group: Vec::new(),
            group_starts: BTreeMap::new(),
            storages: BTreeSet::new(),
            labels: 0,
            opens_on: 0,
            selected: 0,
        };
        let mut shapes = Shapes::default();
        let mut streams = Vec::new();
        // The storages of the objects and the pivot caches that Sheets use,
        // first those that stay.
        let mut objects = [BTreeSet::new(), BTreeSet::new()];
        let mut caches = [BTreeSet::new(), BTreeSet::new()];
        let mut group = None;
        // One for each substream open now: a chart in a Sheet has its own.
        let (mut open, mut opened) = (Vec::<Drawing>::new(), Charge::default());
        let (mut top, mut windows, mut views, mut met) = (0, 0, 0, 0);
        let mut data = Vec::new();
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
            let goes = open.is_empty() && removal.positions.contains(&records.record_start())
                || !open.is_empty() && removal.positions.contains(&top);
            let mark = records.mark();
            let wanted = matches!(
                record,
                kind::LBL
                    | kind::RR_TAB_ID
                    | kind::SX_STREAM_ID
                    | kind::WINDOW1
                    | kind::WINDOW2
                    | kind::SX_VIEW
                    | kind::OBJ
                    | kind::GEL_FRAME
            );
            if wanted {
                data.resize(records.left(), 0);
                records.read(&mut data)?;
            }
            // `Drawing::take` looks at the size of it.
            if record == kind::OBJ {
                records.restore(&mark)?;
            }
            match record {
                kind::BOF => {
                    if open.is_empty() {
                        top = records.record_start();
                        views = 0;
                        met += usize::from(goes && top > 0);
                    }
                    opened.push(&mut open, Drawing::default(), budget)?;
                }
                kind::EOF => {
                    if let Some(mut drawing) = open.pop() {
                        shapes.take(&drawing.data, goes, charge, budget)?;
                        drawing.release(budget);
                    }
                }
                kind::LBL if top == 0 => {
                    charge.add(budget, ENTRY_ESTIMATE)?;
                    removal.name(&data, context, renames, charge, budget)?;
                }
                kind::RR_TAB_ID if top == 0 => {
                    charge.add(budget, data.len())?;
                    let ids = data.as_chunks::<2>().0.iter();
                    removal.ids = ids.map(|&id| u16::from_le_bytes(id)).collect();
                }
                // [MS-XLS] 2.4.303: `idStm`.
                kind::SX_STREAM_ID if top == 0 => {
                    let stream = get_u16(&data, 0);
                    charge.push(&mut streams, stream, budget)?;
                }
                kind::MSO_DRAWING_GROUP if top == 0 => {
                    group.get_or_insert(records.record_start());
                }
                kind::WINDOW1 if top == 0 => {
                    if windows == 0 {
                        removal.opens_on = get_u16(&data, 10).unwrap_or_default().into();
                    }
                    windows += 1;
                }
                kind::WINDOW2 if open.len() == 1 => {
                    // `fSelected`.
                    let selected = get_u16(&data, 0).unwrap_or_default() & 0x0200 != 0;
                    removal.selected += u16::from(goes && views == 0 && selected);
                    views += 1;
                }
                // 2.4.313: `iCache`.
                kind::SX_VIEW => {
                    if let Some(cache) = get_u16(&data, 14) {
                        charge.add(budget, ENTRY_ESTIMATE)?;
                        caches[usize::from(goes)].insert(usize::from(cache));
                    }
                }
                kind::OBJ => {
                    if let Some(id) = Object::read(&data).and_then(|object| object.storage) {
                        charge.add(budget, ENTRY_ESTIMATE)?;
                        objects[usize::from(goes)].insert(id);
                    }
                }
                // 2.4.131: an `OfficeArtFOPT`, the fill of a part of a chart.
                kind::GEL_FRAME => {
                    let count = usize::from(get_u16(&data, 0).unwrap_or_default() >> 4);
                    let options = data.get(8..).unwrap_or_default();
                    shapes.add(options, count, goes, charge, budget)?;
                }
                kind::LABEL_SST if goes => removal.labels = removal.labels.saturating_add(1),
                _ => {}
            }
            // After an EOF, that of a chart, the Sheet goes on.
            if let Some(drawing) = open.last_mut() {
                drawing.take(record, records, budget)?;
            }
        }
        opened.clear(budget);
        // What is in it would stay in the file.
        if met != removal.positions.len() {
            return Err(broken("a removed Sheet is not where it says"));
        }

        let [kept, gone] = objects;
        let objects = gone.difference(&kept).map(|id| format!("MBD{id:08X}"));
        removal.storages.extend(objects);
        let [kept, gone] = caches;
        let mut place = 0;
        for (cache, stream) in streams.into_iter().enumerate() {
            let goes = gone.contains(&cache) && !kept.contains(&cache);
            removal.caches.push((!goes).then_some(place));
            place += u16::from(!goes);
            if let Some(stream) = stream.filter(|_| goes) {
                let path = format!("{PIVOT_CACHES}/{stream:04X}");
                removal.storages.insert(path);
            }
        }
        if let Some(group) = group {
            records.seek(group)?;
            records.next()?;
            removal.change_group(records, &shapes, charge, budget)?;
        }
        Ok(removal)
    }

    /// Takes the next `Lbl`, of `data`: it goes with its Sheet, or if it cites
    /// only removed ones.
    fn name(
        &mut self,
        data: &[u8],
        context: &FormulaContext,
        renames: &mut Renames,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let index = u32::try_from(self.names.len() + 1).unwrap_or(u32::MAX);
        // `itab`.
        let sheet = get_u16(data, 8).and_then(|itab| usize::from(itab).checked_sub(1));
        let of_gone = sheet.is_some_and(|sheet| self.gone.has(sheet));
        let rgce = formulas(kind::LBL, data).unwrap_or_default();
        let mut rgce = rgce.into_iter().filter_map(|at| data.get(at));
        let goes = of_gone || rgce.any(|rgce| self.cites.only_gone(rgce));
        // The others cannot use the name of a removed Sheet.
        if let Some(name) = context.links().1.name(index)
            && !of_gone
            && (goes || sheet.is_some())
        {
            charge.add(budget, GoneNames::estimate(&name.text))?;
            renames.gone_names.push(&name.text, sheet, goes);
        }
        let before = self.names.iter().flatten().count();
        let place = u32::try_from(before + 1).unwrap_or(u32::MAX);
        self.names.push((!goes).then_some(place));
        Ok(())
    }

    /// Whether the storage or the stream at `path` goes, with what is in it.
    pub(super) fn has_path(&self, path: &str) -> bool {
        let path = path.to_ascii_uppercase();
        let top = path.split_once('/').map_or(path.as_str(), |(top, _)| top);
        self.storages.contains(top) || self.storages.contains(&path)
    }

    /// Whether a pivot cache goes.
    pub(super) fn has_caches(&self) -> bool {
        self.caches.contains(&None)
    }

    /// Whether the substream whose BOF is at `top` goes.
    pub(super) fn has_substream(&self, top: u64) -> bool {
        self.positions.contains(&top)
    }

    /// Whether `record` of the Globals Substream goes; `bound` is the number of
    /// the next `BoundSheet8`.
    pub(super) fn goes(&self, record: u16, met: &mut Met, bound: usize) -> bool {
        met.going = match record {
            kind::BOUND_SHEET8 => return self.gone.has(bound),
            kind::LBL => {
                met.names += 1;
                self.names.get(met.names - 1).is_some_and(Option::is_none)
            }
            kind::SX_STREAM_ID => {
                met.caches += 1;
                self.caches.get(met.caches - 1).is_some_and(Option::is_none)
            }
            // The values of the Cells of an RTD function, by the number of
            // their Sheet: the program asks its server again.
            kind::RTD => true,
            // [MS-XLS] 2.1.7.20.3: `LBL`, `PIVOTCACHEDEFINITION`, `RTD`.
            kind::NAME_CMT
            | kind::NAME_FN_GRP12
            | kind::NAME_PUBLISH
            | kind::SXVS
            | kind::D_CON_REF
            | kind::D_CON_NAME
            | kind::D_CON_BIN
            | kind::SX_TBL
            | kind::SX_TB_RG_IITM
            | kind::SX_TB_PG
            | kind::SX_STRING
            | kind::DB_OR_PARAM_QRY
            | kind::SX_ADDL
            | kind::CONTINUE_FRT => return met.going,
            _ => false,
        };
        met.going
    }

    /// Changes the `data` of a record that stays, of the substream whose BOF is
    /// at `top`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Formula that cites a removed Sheet, or a
    /// name that goes with it, or that cannot be read.
    pub(super) fn change(&self, record: u16, data: &mut [u8], top: u64) -> Result<()> {
        match record {
            // `itab`.
            kind::LBL => {
                let itab = get_u16(data, 8).unwrap_or_default();
                if let Some(sheet) = usize::from(itab).checked_sub(1)
                    && let Some(place) = self.gone.place(sheet)
                    && let Ok(itab) = u16::try_from(place + 1)
                {
                    data[8..10].copy_from_slice(&itab.to_le_bytes());
                }
            }
            kind::SX_VIEW => {
                let cache = get_u16(data, 14).map(usize::from);
                let place = cache.and_then(|cache| self.caches.get(cache).copied().flatten());
                if let Some(place) = place {
                    data[14..16].copy_from_slice(&place.to_le_bytes());
                }
            }
            kind::USER_BVIEW => self.change_view(data),
            kind::FEATURE11 | kind::FEATURE12
                if self.moves_names() && table_has_formulas(data) != Some(false) =>
            {
                return Err(self.refused("a table with a Formula of its own", top, None));
            }
            _ => {}
        }
        let (what, cell) = match record {
            kind::FORMULA => ("the Formula", get_u16(data, 0).zip(get_u16(data, 2))),
            kind::ARRAY | kind::SHR_FMLA => {
                let column = data.get(4).copied().map(u16::from);
                ("the Formula", get_u16(data, 0).zip(column))
            }
            kind::LBL => ("a defined name", None),
            kind::CF | kind::CF12 => ("a conditional format", None),
            kind::DV => ("a data validation", None),
            kind::OBJ | kind::TX_O => ("a shape or a control", None),
            kind::BRAI => ("a chart", None),
            _ => return Ok(()),
        };
        let unread = || self.refused(what, top, cell);
        for at in formulas(record, data).ok_or_else(unread)? {
            let rgce = data.get_mut(at).ok_or_else(unread)?;
            let mut gone = false;
            let visited = visit_citations(rgce, |citation| match citation {
                Citation::Sheets(ixti) => gone |= self.cites.get(ixti).gone,
                Citation::Name(ixti, index) => {
                    let xti = ixti.map(|ixti| self.cites.get(ixti));
                    if xti.is_some_and(|xti| !xti.own) {
                        return;
                    }
                    gone |= xti.is_some_and(|xti| xti.gone);
                    let at = u32::from_le_bytes(*index).checked_sub(1);
                    match at.and_then(|at| self.names.get(at as usize)) {
                        Some(Some(place)) => *index = place.to_le_bytes(),
                        Some(None) => gone = true,
                        // It leads to no name.
                        None => {}
                    }
                }
            });
            visited.ok_or_else(unread)?;
            if gone {
                let error = if record == kind::LBL {
                    let name = name_text(data);
                    let why = format!(
                        "the defined name {name:?} cites a removed Sheet and something else, or \
                         a name that goes with it"
                    );
                    Error::new(ErrorKind::EditRefused, why)
                } else {
                    cites_gone(what)
                };
                return Err(error.with_location(self.place(top, cell)));
            }
        }
        Ok(())
    }

    /// Whether a name that stays has another index.
    fn moves_names(&self) -> bool {
        let last = self.names.iter().rposition(Option::is_some);
        let first = self.names.iter().position(Option::is_none);
        first.zip(last).is_some_and(|(first, last)| first < last)
    }

    /// A custom view that opens on a removed Sheet opens on the first visible
    /// one ([MS-XLS] 2.4.333 `UserBView`).
    fn change_view(&self, data: &mut [u8]) {
        let id = |number: usize| self.ids.get(number).copied();
        let sheet = get_u16(data, 4);
        let sheet = sheet.and_then(|sheet| self.ids.iter().position(|&id| id == sheet));
        if !sheet.is_some_and(|sheet| self.gone.has(sheet)) {
            return;
        }
        if let Some(first) = id(self.first) {
            data[4..6].copy_from_slice(&first.to_le_bytes());
        } else if let Some(flags) = data.get_mut(43) {
            // A new Sheet, which has no view: `fInvalidTabId`.
            *flags |= 0x10;
        }
    }

    fn refused(&self, what: &str, top: u64, cell: Option<(u16, u16)>) -> Error {
        let why = format!("{what} cannot be read, and may cite a removed Sheet");
        Error::new(ErrorKind::EditRefused, why).with_location(self.place(top, cell))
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

    /// Finds what changes in the drawing group, whose first record `records`
    /// are at ([MS-ODRAW] 2.2.12): the images that only the removed Sheets use
    /// leave an empty slot, as in Excel, so that the others keep their index,
    /// and their drawings no longer count. One that cannot be read stays.
    fn change_group<R: Read + Seek>(
        &mut self,
        records: &mut Records<R>,
        shapes: &Shapes,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut group = Group {
            starts: BTreeMap::from([(records.record_start(), 0)]),
            records,
            at: 0,
        };
        let mut edits = Vec::new();
        if group.edits(shapes, &mut edits, charge, budget)?.is_some() && !edits.is_empty() {
            edits.sort_unstable_by_key(|(range, _)| range.start);
            // The fragments after the last one read.
            while group.go_on()? {
                group.skip(group.records.left())?;
            }
            charge.add(budget, group.starts.len() * ENTRY_ESTIMATE)?;
            (self.group, self.group_starts) = (edits, group.starts);
        }
        Ok(())
    }

    /// Changes the `data` of the fragment at `position` if it is of the drawing
    /// group; `false` if nothing is left of it.
    pub(super) fn change_fragment(&self, position: u64, data: &mut Vec<u8>) -> bool {
        let Some(&start) = self.group_starts.get(&position) else {
            return true;
        };
        let new = piece(data, &self.group, start..start + data.len());
        let stays = !new.is_empty() || data.is_empty();
        *data = new;
        stays
    }
}

/// [MS-ODRAW] 2.2.12 `OfficeArtDggContainer`, 2.2.48 `OfficeArtFDGGBlock`,
/// 2.2.20 `OfficeArtBStoreContainer`, 2.2.32 `OfficeArtFBSE` and 2.2.49
/// `OfficeArtFDG`.
const DGG_CONTAINER: u16 = 0xF000;
const FDGG_BLOCK: u16 = 0xF006;
const BLIP_STORE: u16 = 0xF001;
const FBSE: u16 = 0xF007;
const FDG: u16 = 0xF008;

/// `fBid` and `fComplex` of 2.2.7 `OfficeArtFOPTEOPID`: the value is the index of
/// a blip, or the length of the data after the properties.
const BLIP_ID: u16 = 0x4000;

/// An `OfficeArtFBSE` without a blip, as Excel leaves it: `cRef` is 0 and `tag`
/// 0xFF.
const EMPTY_SLOT: [u8; 44] = {
    let mut slot = [0; 44];
    slot[0] = 2;
    [slot[2], slot[3]] = FBSE.to_le_bytes();
    slot[4] = 36;
    slot[26] = 0xFF;
    slot
};

impl Shapes {
    /// Takes the drawing `data` of a Sheet that `goes` or not.
    fn take(
        &mut self,
        data: &[u8],
        goes: bool,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut at = 0;
        while at < data.len() {
            // [MS-ODRAW] 2.2.1 `OfficeArtRecordHeader`.
            let head = get_u16(data, at).zip(get_u16(data, at + 2));
            let Some(((head, kind), len)) = head.zip(get_u32(data, at + 4)) else {
                self.unread = true;
                return Ok(());
            };
            at += 8;
            if head & 0x0F == 0x0F {
                continue;
            }
            let Some(atom) = data.get(at..).and_then(|rest| rest.get(..len as usize)) else {
                self.unread = true;
                return Ok(());
            };
            at += atom.len();
            let instance = head >> 4;
            if OPTIONS.contains(&kind) {
                self.add(atom, instance.into(), goes, charge, budget)?;
            } else if kind == FDG && goes {
                charge.add(budget, ENTRY_ESTIMATE)?;
                let shapes = get_u32(atom, 0).unwrap_or_default();
                self.drawings.insert(instance.into(), shapes);
            }
        }
        Ok(())
    }

    /// Takes the blips that the first `count` properties of `options` use.
    fn add(
        &mut self,
        options: &[u8],
        count: usize,
        goes: bool,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        for property in options.as_chunks::<6>().0.iter().take(count) {
            let id = u16_at(property, 0);
            let Some(blip) = get_u32(property, 2).filter(|&blip| blip > 0) else {
                continue;
            };
            if id & (BLIP_ID | COMPLEX) != BLIP_ID {
                continue;
            }
            charge.add(budget, ENTRY_ESTIMATE)?;
            if goes {
                *self.gone.entry(blip).or_default() += 1;
            } else {
                self.kept.insert(blip);
            }
        }
        Ok(())
    }
}

/// The data of the drawing group, across its records and those that continue
/// them.
struct Group<'a, R> {
    records: &'a mut Records<R>,
    /// How much of it is read, and where each fragment starts in it.
    at: usize,
    starts: BTreeMap<u64, usize>,
}

impl<R: Read + Seek> Group<'_, R> {
    /// Goes to the next fragment with something, if this one is read; `false`
    /// at the end.
    fn go_on(&mut self) -> Result<bool> {
        while self.records.left() == 0 {
            if !self.records.next_fragment()?
                && self.records.next()? != Some(kind::MSO_DRAWING_GROUP)
            {
                return Ok(false);
            }
            self.starts.insert(self.records.fragment_start(), self.at);
        }
        Ok(true)
    }

    /// The next `N` bytes, `None` past the end.
    fn read<const N: usize>(&mut self) -> Result<Option<[u8; N]>> {
        let mut bytes = [0; N];
        for byte in bytes.chunks_mut(1) {
            if !self.go_on()? {
                return Ok(None);
            }
            self.records.read(byte)?;
            self.at += 1;
        }
        Ok(Some(bytes))
    }

    /// Skips `count` bytes; `None` past the end.
    fn skip(&mut self, count: usize) -> Result<Option<()>> {
        let mut left = count;
        while left > 0 {
            if !self.go_on()? {
                return Ok(None);
            }
            let now = left.min(self.records.left());
            self.records.skip_across(now)?;
            self.at += now;
            left -= now;
        }
        Ok(Some(()))
    }

    /// The next header: `recType`, and where its record ends.
    fn head(&mut self) -> Result<Option<(u16, usize)>> {
        let head = self.read::<8>()?;
        Ok(head.and_then(|head| {
            let len = get_u32(&head, 4)? as usize;
            Some((u16_at(&head, 2), self.at.checked_add(len)?))
        }))
    }

    /// Adds to `edits` what changes without the `gone` shapes of `shapes`;
    /// `None` for a group that cannot be read.
    fn edits(
        &mut self,
        shapes: &Shapes,
        edits: &mut Vec<(Range<usize>, Vec<u8>)>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<()>> {
        let Some((DGG_CONTAINER, end)) = self.head()? else {
            return Ok(None);
        };
        let mut shorter = 0;
        while self.at < end {
            let start = self.at;
            let Some((kind, child_end)) = self.head()?.filter(|&(_, at)| at <= end) else {
                return Ok(None);
            };
            match kind {
                FDGG_BLOCK if child_end - self.at >= 16 => {
                    if self.count_drawings(child_end, shapes, edits)?.is_none() {
                        return Ok(None);
                    }
                }
                BLIP_STORE if !shapes.unread => {
                    let less = self.empty_blips(child_end, shapes, edits, charge, budget)?;
                    let Some(less) = less else {
                        return Ok(None);
                    };
                    let len = child_end - start - 8 - less;
                    edits.push((start + 4..start + 8, length(len)));
                    shorter += less;
                }
                _ => {}
            }
            if self.skip(child_end - self.at)?.is_none() {
                return Ok(None);
            }
        }
        edits.push((4..8, length(end - 8 - shorter)));
        Ok(Some(()))
    }

    /// The drawings that go in the `OfficeArtFDGGBlock` that ends at `end`:
    /// `cspSaved` and `cdgSaved` count the others, and their clusters of
    /// identifiers are of none, as in Excel.
    fn count_drawings(
        &mut self,
        end: usize,
        shapes: &Shapes,
        edits: &mut Vec<(Range<usize>, Vec<u8>)>,
    ) -> Result<Option<()>> {
        let counts = self.at + 8;
        let Some(head) = self.read::<16>()? else {
            return Ok(None);
        };
        let of_gone = shapes
            .drawings
            .values()
            .fold(0, |a: u32, b| a.saturating_add(*b));
        let drawings = u32::try_from(shapes.drawings.len()).unwrap_or(u32::MAX);
        let [saved, left] = [(8, of_gone), (12, drawings)]
            .map(|(at, gone)| get_u32(&head, at).unwrap_or_default().saturating_sub(gone));
        let new = [saved.to_le_bytes(), left.to_le_bytes()].concat();
        edits.push((counts..counts + 8, new));
        while end - self.at >= 8 {
            let start = self.at;
            let Some(cluster) = self.read::<8>()? else {
                return Ok(None);
            };
            // 2.2.46: `dgid`.
            let drawing = get_u32(&cluster, 0).unwrap_or_default();
            if shapes.drawings.contains_key(&drawing) {
                edits.push((start..start + 4, vec![0; 4]));
            }
        }
        Ok(Some(()))
    }

    /// Empties the slots of the blips that only the removed Sheets use, in the
    /// `OfficeArtBStoreContainer` that ends at `end`, and gives how many bytes
    /// go.
    fn empty_blips(
        &mut self,
        end: usize,
        shapes: &Shapes,
        edits: &mut Vec<(Range<usize>, Vec<u8>)>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<usize>> {
        let (mut index, mut less) = (0, 0);
        while self.at < end {
            let start = self.at;
            let Some((kind, slot_end)) = self.head()?.filter(|&(_, at)| at <= end) else {
                return Ok(None);
            };
            index += 1;
            if let Some(&uses) = shapes.gone.get(&index)
                && kind == FBSE
                && slot_end - self.at >= 36
            {
                charge.add(budget, ENTRY_ESTIMATE)?;
                if shapes.kept.contains(&index) {
                    let Some(slot) = self.read::<28>()? else {
                        return Ok(None);
                    };
                    // `cRef`.
                    let left = get_u32(&slot, 24).unwrap_or_default();
                    let left = left.saturating_sub(uses).max(1);
                    edits.push((start + 32..start + 36, left.to_le_bytes().into()));
                } else {
                    edits.push((start..slot_end, EMPTY_SLOT.into()));
                    less += slot_end - start - EMPTY_SLOT.len();
                }
            }
            if self.skip(slot_end - self.at)?.is_none() {
                return Ok(None);
            }
        }
        Ok(Some(less))
    }
}

/// `recLen` of a container, which is no longer than it was.
fn length(len: usize) -> Vec<u8> {
    u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes().into()
}

/// The name of the `Lbl` of `data`, for the errors.
fn name_text(data: &[u8]) -> String {
    let count = data.get(3).copied().map_or(0, usize::from);
    let wide = data.get(14).is_some_and(|flags| flags & HIGH_BYTE != 0);
    let bytes = data.get(15..).unwrap_or_default();
    if wide {
        let units = bytes.as_chunks::<2>().0.iter().take(count);
        let units: Vec<u16> = units.map(|&unit| u16::from_le_bytes(unit)).collect();
        return String::from_utf16_lossy(&units);
    }
    bytes
        .iter()
        .take(count)
        .map(|&byte| char::from(byte))
        .collect()
}

/// Where the `rgce` of the Formulas in the `data` of a `record` are, without
/// those that cannot cite anything; `None` if it cannot be read.
fn formulas(record: u16, data: &[u8]) -> Option<Vec<Range<usize>>> {
    let mut found = Fields {
        data,
        at: 0,
        formulas: Vec::new(),
    };
    match record {
        // [MS-XLS] 2.4.127: the Cell, the XF, the result, the flags, `chn`.
        kind::FORMULA => {
            found.skip(20)?;
            found.formula(0)?;
        }
        // 2.4.4: `ref`, the flags, `unused`.
        kind::ARRAY => {
            found.skip(12)?;
            found.formula(0)?;
        }
        // 2.4.260: `ref`, `reserved`, `cUse`.
        kind::SHR_FMLA => {
            found.skip(8)?;
            found.formula(0)?;
        }
        // 2.4.150: `cch` and `cce`, the rest of the 14 bytes, the name.
        kind::LBL => {
            let (count, cce) = (*data.get(3)?, get_u16(data, 4)?);
            found.skip(14)?;
            found.characters(count.into())?;
            found.rgce(cce.into())?;
        }
        // 2.4.42: `cce1` and `cce2`; the two formulas are at the end.
        kind::CF => {
            let sizes = [get_u16(data, 2)?, get_u16(data, 4)?].map(usize::from);
            found.at = data.len().checked_sub(sizes[0] + sizes[1])?;
            found.rgce(sizes[0])?;
            found.rgce(sizes[1])?;
        }
        kind::CF12 => found.rule()?,
        // 2.4.95: the flags, the four texts, and before each `rgce` its `cce`
        // and two bytes.
        kind::DV => {
            found.skip(4)?;
            for _ in 0..4 {
                let count = found.u16()?;
                found.characters(count.into())?;
            }
            found.formula(2)?;
            found.formula(2)?;
        }
        // 2.4.29: `id`, `rt`, the flags, `ifmt`.
        kind::BRAI => {
            found.skip(6)?;
            found.formula(0)?;
        }
        // 2.4.329: up to `ifntEmpty`; a program can leave the formula out.
        kind::TX_O => {
            found.skip(16)?;
            if found.at < data.len() {
                found.object_formula()?;
            }
        }
        kind::OBJ => return Object::read(data).map(|object| object.formulas),
        _ => {}
    }
    Some(found.formulas)
}

/// The fields of a record, one after the other.
struct Fields<'a> {
    data: &'a [u8],
    at: usize,
    formulas: Vec<Range<usize>>,
}

impl Fields<'_> {
    fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count)?;
        (self.at <= self.data.len()).then_some(())
    }

    fn u8(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn u16(&mut self) -> Option<u16> {
        let value = get_u16(self.data, self.at)?;
        self.at += 2;
        Some(value)
    }

    fn u32(&mut self) -> Option<u32> {
        let value = get_u32(self.data, self.at)?;
        self.at += 4;
        Some(value)
    }

    /// Skips the byte of flags of a string and its `count` characters.
    fn characters(&mut self, count: usize) -> Option<()> {
        let wide = self.u8()? & HIGH_BYTE != 0;
        self.skip(if wide { 2 * count } else { count })
    }

    /// Takes an `rgce` of `cce` bytes.
    fn rgce(&mut self, cce: usize) -> Option<()> {
        let start = self.at;
        self.skip(cce)?;
        if cce > 0 {
            self.formulas.push(start..self.at);
        }
        Some(())
    }

    /// Takes a `cce`, `unused` bytes and the `rgce`.
    fn formula(&mut self, unused: usize) -> Option<()> {
        let cce = self.u16()?;
        self.skip(unused)?;
        self.rgce(cce.into())
    }

    /// Takes an [MS-XLS] 2.5.187 `ObjFmla`; whether its formula is a `PtgTbl`,
    /// that of an object with data elsewhere.
    fn object_formula(&mut self) -> Option<bool> {
        let size = self.u16()?;
        let start = self.at;
        self.skip(size.into())?;
        let end = std::mem::replace(&mut self.at, start);
        if size == 0 {
            return Some(false);
        }
        let cce = self.u16()? & 0x7FFF;
        self.skip(4)?;
        let elsewhere = self.data.get(self.at) == Some(&super::formula::PTG_TBL);
        self.rgce(cce.into())?;
        (self.at <= end).then_some(())?;
        self.at = end;
        Some(elsewhere)
    }

    /// Takes a [MS-XLS] 2.4.43 `CF12`.
    fn rule(&mut self) -> Option<()> {
        // `frtRefHeader`, `ct`, `cp`.
        self.skip(12)?;
        let kind = self.u8()?;
        self.skip(1)?;
        let sizes = [self.u16()?, self.u16()?];
        // 2.5.96 `DXFN12`.
        let format = self.u32()? as usize;
        self.skip(if format == 0 { 2 } else { format })?;
        for size in sizes {
            self.rgce(size.into())?;
        }
        self.formula(0)?;
        // The flags, `ipriority`, `icfTemplate`.
        self.skip(5)?;
        let parameters = self.u8()?;
        self.skip(parameters.into())?;
        // How many `CFVO` (2.5.39) there are, and what follows each.
        let (count, after) = match kind {
            // 2.5.32 `CFGradient`: `cInterpCurve`; `numDomain`.
            3 => {
                self.skip(3)?;
                let count = self.u8()?;
                self.skip(2)?;
                (count, 8)
            }
            // 2.5.22 `CFDatabar`.
            4 => {
                self.skip(22)?;
                (2, 0)
            }
            // 2.5.36 `CFMultistate`: `cStates`; `fEqual` and `unused`.
            6 => {
                self.skip(3)?;
                let count = self.u8()?;
                self.skip(2)?;
                (count, 5)
            }
            _ => (0, 0),
        };
        for _ in 0..count {
            let kind = self.u8()?;
            let cce = self.u16()?;
            self.rgce(cce.into())?;
            // `numValue`, not for the minimum and the maximum.
            if cce == 0 && !matches!(kind, 2 | 3) {
                self.skip(8)?;
            }
            self.skip(after)?;
        }
        Some(())
    }
}

/// What an [MS-XLS] 2.4.181 `Obj` has elsewhere.
struct Object {
    formulas: Vec<Range<usize>>,
    /// The number of the storage of its data ([MS-XLS] 2.1.7.6).
    storage: Option<u32>,
}

/// The `ft` of the structures of an `Obj` with formulas: 2.5.148 `FtMacro`, the
/// two of 2.5.189 `ObjLinkFmla`, 2.5.147 `FtLbsData` and 2.5.150 `FtPictFmla`,
/// whose flags are in 2.5.151 `FtPioGrbit`.
const FT_END: u16 = 0x00;
const FT_MACRO: u16 = 0x04;
const FT_FLAGS: u16 = 0x08;
const FT_PICTURE: u16 = 0x09;
const FT_LINKS: [u16; 2] = [0x0E, 0x14];
const FT_LIST: u16 = 0x13;
/// `fCtl` and `fPrstm`: an `ActiveX` control, and data in the `Ctls` stream.
const F_CONTROL: u16 = 0x10;
const F_IN_STREAM: u16 = 0x20;

impl Object {
    fn read(data: &[u8]) -> Option<Self> {
        let mut fields = Fields {
            data,
            at: 0,
            formulas: Vec::new(),
        };
        let (mut flags, mut storage) = (0, None);
        while data.len() - fields.at >= 4 {
            let start = fields.at;
            let (kind, size) = (fields.u16()?, fields.u16()?);
            match kind {
                FT_END => break,
                // The last one, whose `cb` says something else.
                FT_LIST => {
                    if size > 0 {
                        fields.object_formula()?;
                    }
                    break;
                }
                FT_MACRO | FT_LINKS_0 | FT_LINKS_1 => {
                    // `cb` is the `cbFmla`.
                    fields.at = start + 2;
                    fields.object_formula()?;
                }
                FT_FLAGS => flags = get_u16(data, fields.at)?,
                FT_PICTURE => {
                    let end = fields.at + usize::from(size);
                    if fields.object_formula()? && end - fields.at >= 4 {
                        // `lPosInCtlStm`.
                        let place = fields.u32()?;
                        if flags & F_IN_STREAM == 0 {
                            storage = Some(place);
                        }
                    }
                    if flags & F_CONTROL != 0 && end > fields.at {
                        if flags & F_IN_STREAM != 0 {
                            fields.skip(4)?;
                        }
                        // 2.5.203 `PictFmlaKey`.
                        let key = fields.u32()?;
                        fields.skip(key as usize)?;
                        fields.object_formula()?;
                        fields.object_formula()?;
                    }
                }
                _ => {}
            }
            fields.at = start + 4;
            fields.skip(size.into())?;
        }
        Some(Self {
            formulas: fields.formulas,
            storage,
        })
    }
}

const FT_LINKS_0: u16 = FT_LINKS[0];
const FT_LINKS_1: u16 = FT_LINKS[1];

/// Whether a column of the table of the [MS-XLS] 2.4.114 `Feature11` or 2.4.115
/// `Feature12` of `data` has a formula, besides those of its Cells; `None` if it
/// cannot be read.
fn table_has_formulas(data: &[u8]) -> Option<bool> {
    let mut fields = Fields {
        data,
        at: 0,
        formulas: Vec::new(),
    };
    // `frtRefHeaderU`, `isf`, `reserved1`, `reserved2`, `cref2`, `cbFeatData`,
    // `reserved3`, `refs2`.
    fields.skip(19)?;
    let ranges = fields.u16()?;
    fields.skip(6 + 8 * usize::from(ranges))?;
    // 2.5.266 `TableFeatureType`: `lt`, `idList`, `crwHeader`, then up to the
    // flags, and up to the name.
    let source = fields.u32()?;
    fields.skip(4)?;
    let header = fields.u32()?;
    fields.skip(16)?;
    let flags = fields.u32()?;
    fields.skip(32)?;
    let bit = |flags: u32, bit: u32| flags >> bit & 1 == 1;
    let string = |fields: &mut Fields<'_>| {
        let count = fields.u16()?;
        fields.characters(count.into())
    };
    string(&mut fields)?;
    let columns = fields.u16()?;
    // `fLoadCSPName`, `fLoadEntryId`.
    for optional in [14, 20] {
        if bit(flags, optional) {
            string(&mut fields)?;
        }
    }
    for column in 1..=columns {
        // 2.5.113 `Feat11FieldDataItem`.
        fields.skip(16)?;
        let total_format = fields.u32()? as usize;
        fields.skip(4)?;
        let of_column = fields.u32()?;
        let insert_format = fields.u32()? as usize;
        fields.skip(4)?;
        // `fLoadFmla`, `fLoadTotalFmla`.
        if bit(of_column, 3) || bit(of_column, 7) {
            return Some(true);
        }
        if column == columns {
            break;
        }
        string(&mut fields)?;
        // `fSingleCell`.
        if !bit(flags, 9) {
            string(&mut fields)?;
        }
        fields.skip(total_format)?;
        fields.skip(insert_format)?;
        // `fAutoFilter`.
        if bit(flags, 1) {
            let filter = fields.u32()? as usize;
            fields.skip(2 + filter)?;
        }
        // `fLoadXmapi`: `iXmapMac`, then of each its flags, `dwMapId` and
        // `rgbXPath`.
        if bit(of_column, 2) {
            for _ in 0..fields.u16()? {
                fields.skip(8)?;
                string(&mut fields)?;
            }
        }
        // `fLoadTotalStr`.
        if bit(of_column, 10) {
            string(&mut fields)?;
        }
        // What a list of a web server, or a header that is not there, adds is
        // not read.
        match source {
            1 => return None,
            3 => fields.skip(4)?,
            _ => {}
        }
        if header == 0 && !bit(flags, 9) {
            return None;
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_gets_shorter() {
        let mut gone = GoneSheets::default();
        gone.insert(0);
        gone.insert(2);
        let found = [(0, 0), (0, 1), (0, 4), (1, 2), (2, 2), (3, 4)];
        let found = found.map(|(first, last)| gone.range(first, last));
        let expected = [
            None,
            Some((0, 0)),
            Some((0, 2)),
            Some((0, 0)),
            None,
            Some((1, 2)),
        ];
        assert_eq!(found, expected);
    }
}
